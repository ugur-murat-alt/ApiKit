//! TypeScript for the registered operations, from the schemas the runtime
//! decodes and encodes with. No external generator is involved.
use crate::contracts::sorted;
use apikit::{
    operations::{OperationContract, OperationTransport},
    Api,
};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const CLIENT: &str = include_str!("client.ts");

/// The client without what only live operations need, unless there are some.
fn client(live: bool) -> String {
    let mut text = String::with_capacity(CLIENT.len());
    let mut skips = false;
    for line in CLIENT.lines() {
        match line.trim() {
            "// live:begin" => skips = !live,
            "// live:end" => skips = false,
            _ if skips => {}
            _ => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    let one_reply = if live {
        "Exclude<OperationName, LiveOperationName>"
    } else {
        "OperationName"
    };
    text.replace("OneReply", one_reply)
}

/// The types of every operation reachable from outside the process and, when a
/// connection speaks the built-in message format, a small client for it. The
/// text depends only on the registered operations, so it can be committed and
/// compared.
pub fn typescript(api: &Api, types_only: bool) -> Result<String, String> {
    api.check()
        .map_err(|_| "invalid application configuration".to_owned())?;
    render(api.name(), &api.operation_contracts(), types_only)
}

fn render(api: &str, contracts: &[OperationContract], types_only: bool) -> Result<String, String> {
    let mut contracts: Vec<_> = contracts
        .iter()
        .filter(|contract| !contract.transports.is_empty())
        .collect();
    if contracts.is_empty() {
        return Err("no operation is reachable over HTTP or a connection".into());
    }
    contracts.sort_by(|a, b| a.name.cmp(&b.name));
    let speaks_json = contracts.iter().any(|contract| {
        contract.transports.iter().any(
            |transport| matches!(transport, OperationTransport::WebSocket { format, .. } if *format == "json"),
        )
    });
    let with_client = !types_only && speaks_json;
    let mut types = Types::default();
    types.taken.extend(
        [
            "Operations",
            "OperationName",
            "OperationError",
            "OperationClient",
            "CallOptions",
            "LiveOperationName",
            "FollowOptions",
            "LiveEvent",
            "LiveStream",
            // Globals a generated declaration would shadow.
            "Array",
            "Error",
            "Promise",
            "Record",
            "WebSocket",
        ]
        .map(str::to_owned),
    );
    let mut map = String::new();
    let mut live = false;
    for contract in contracts {
        let failed = |error: String| format!("operation {}: {error}", contract.name);
        let input = match &contract.input {
            Some(schema) => types.root(schema, "Input").map_err(failed)?,
            None => "undefined".into(),
        };
        let output = types.root(&contract.output, "Output").map_err(failed)?;
        let events = match &contract.events {
            Some(schema) => {
                live = true;
                format!("; events: {}", types.root(schema, "Event").map_err(failed)?)
            }
            None => String::new(),
        };
        comment(&mut map, contract.summary.as_deref(), 1);
        let _ = writeln!(
            map,
            "  {}: {{ input: {input}; output: {output}{events} }};",
            quoted(&contract.name)
        );
    }
    let mut text = format!(
        "// Generated from the registered operations of {}. Do not edit.\n",
        api.replace(char::is_control, " ")
    );
    for (name, body) in &types.declarations {
        text.push('\n');
        text.push_str(&body.replacen("\u{0}", name, 1));
    }
    let _ = write!(
        text,
        "\n/** Every operation: what it takes and what it returns. */\nexport interface Operations {{\n{map}}}\n\nexport type OperationName = keyof Operations;\n"
    );
    if with_client {
        text.push('\n');
        text.push_str(&client(live));
    }
    Ok(text)
}

#[derive(Default)]
struct Types {
    /// Name by its schema and everything the schema refers to.
    names: BTreeMap<String, String>,
    taken: BTreeSet<String>,
    declarations: BTreeMap<String, String>,
}

struct Scope<'a> {
    root: &'a Value,
    /// Reading and writing one Rust type can differ, for example when a field
    /// has a default. Such a type is declared once per direction.
    side: &'static str,
}

impl Types {
    fn root(&mut self, schema: &Value, side: &'static str) -> Result<String, String> {
        let scope = Scope { root: schema, side };
        let title = schema.get("title").and_then(Value::as_str);
        let declared = ["properties", "enum", "oneOf", "anyOf", "allOf"]
            .iter()
            .any(|key| schema.get(key).is_some());
        match title {
            Some(title) if declared => {
                let mut body = schema.clone();
                if let Some(body) = body.as_object_mut() {
                    for key in ["$schema", "$defs", "title"] {
                        body.remove(key);
                    }
                }
                self.named(title, &body, &scope)
            }
            _ => self.inline(schema, &scope, 1),
        }
    }

    fn named(&mut self, name: &str, body: &Value, scope: &Scope<'_>) -> Result<String, String> {
        let key = format!("{name}\n{}", closure(body, scope.root)?);
        if let Some(name) = self.names.get(&key) {
            return Ok(name.clone());
        }
        let base = pascal(name);
        let mut chosen = base.clone();
        let mut attempt = 1;
        while !self.taken.insert(chosen.clone()) {
            chosen = match attempt {
                1 => format!("{base}{}", scope.side),
                n => format!("{base}{}{n}", scope.side),
            };
            attempt += 1;
        }
        self.names.insert(key, chosen.clone());
        let mut text = String::new();
        comment(
            &mut text,
            body.get("description").and_then(Value::as_str),
            0,
        );
        let definition = self.inline(body, scope, 0)?;
        let _ = writeln!(text, "export type \u{0} = {definition};");
        self.declarations.insert(chosen.clone(), text);
        Ok(chosen)
    }

    fn reference(&mut self, reference: &str, scope: &Scope<'_>) -> Result<String, String> {
        if reference == "#" {
            return self.root(scope.root, scope.side);
        }
        let target = target(reference, scope.root)?;
        let name = reference.rsplit('/').next().unwrap_or("Type");
        self.named(&name.replace("~1", "_").replace("~0", "_"), target, scope)
    }

    fn inline(
        &mut self,
        schema: &Value,
        scope: &Scope<'_>,
        depth: usize,
    ) -> Result<String, String> {
        let schema = match schema {
            Value::Bool(false) => return Ok("never".into()),
            Value::Object(schema) => schema,
            _ => return Ok("unknown".into()),
        };
        if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
            return self.reference(reference, scope);
        }
        if let Some(value) = schema.get("const") {
            return Ok(value.to_string());
        }
        if let Some(values) = schema.get("enum").and_then(Value::as_array) {
            return Ok(union(values.iter().map(Value::to_string).collect()));
        }
        let mut parts = Vec::new();
        let kinds: Vec<&str> = match schema.get("type") {
            Some(Value::String(kind)) => vec![kind],
            Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
            _ if schema.contains_key("properties") => vec!["object"],
            _ => Vec::new(),
        };
        let mut alternatives = Vec::new();
        // An object that only says "object" beside its variants adds nothing.
        let composed = ["oneOf", "anyOf", "allOf"]
            .iter()
            .any(|key| schema.contains_key(*key));
        let plain = composed
            && !schema.contains_key("properties")
            && !schema.contains_key("additionalProperties");
        for kind in kinds {
            alternatives.push(match kind {
                "string" => "string".into(),
                "integer" | "number" => "number".into(),
                "boolean" => "boolean".into(),
                "null" => "null".into(),
                "array" => self.array(schema, scope, depth)?,
                "object" if plain => continue,
                "object" => self.object(schema, scope, depth)?,
                other => return Err(format!("unsupported schema type {other}")),
            });
        }
        if !alternatives.is_empty() {
            parts.push(union(alternatives));
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(variants) = schema.get(key).and_then(Value::as_array) {
                let variants = variants
                    .iter()
                    .map(|variant| self.inline(variant, scope, depth))
                    .collect::<Result<_, _>>()?;
                parts.push(union(variants));
            }
        }
        if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
            for part in all {
                parts.push(self.inline(part, scope, depth)?);
            }
        }
        Ok(match parts.len() {
            0 => "unknown".into(),
            1 => parts.remove(0),
            _ => parts
                .into_iter()
                .map(|part| {
                    if part.contains(" | ") {
                        format!("({part})")
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>()
                .join(" & "),
        })
    }

    fn array(
        &mut self,
        schema: &Map<String, Value>,
        scope: &Scope<'_>,
        depth: usize,
    ) -> Result<String, String> {
        if let Some(items) = schema.get("prefixItems").and_then(Value::as_array) {
            let mut fixed = items
                .iter()
                .map(|item| self.inline(item, scope, depth))
                .collect::<Result<Vec<_>, _>>()?;
            let closed = schema.get("maxItems").and_then(Value::as_u64) == Some(items.len() as u64)
                || schema.get("items") == Some(&Value::Bool(false));
            if !closed {
                let rest = match schema.get("items") {
                    Some(rest) => self.inline(rest, scope, depth)?,
                    None => "unknown".into(),
                };
                fixed.push(format!("...Array<{rest}>"));
            }
            return Ok(format!("[{}]", fixed.join(", ")));
        }
        let item = match schema.get("items") {
            Some(item) => self.inline(item, scope, depth)?,
            None => "unknown".into(),
        };
        Ok(format!("Array<{item}>"))
    }

    fn object(
        &mut self,
        schema: &Map<String, Value>,
        scope: &Scope<'_>,
        depth: usize,
    ) -> Result<String, String> {
        let extra = schema.get("additionalProperties");
        let Some(properties) = schema
            .get("properties")
            .and_then(Value::as_object)
            .filter(|properties| !properties.is_empty())
        else {
            let value = match extra {
                Some(Value::Bool(false)) => "never".into(),
                Some(extra) => self.inline(extra, scope, depth)?,
                None => "unknown".into(),
            };
            return Ok(format!("Record<string, {value}>"));
        };
        let required: BTreeSet<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        // Object order depends on an optional serde_json feature.
        let properties: BTreeMap<_, _> = properties.iter().collect();
        let mut text = "{\n".to_owned();
        for (name, property) in properties {
            comment(
                &mut text,
                property.get("description").and_then(Value::as_str),
                depth + 1,
            );
            let _ = writeln!(
                text,
                "{}{}{}: {};",
                "  ".repeat(depth + 1),
                key(name),
                if required.contains(name.as_str()) {
                    ""
                } else {
                    "?"
                },
                self.inline(property, scope, depth + 1)?
            );
        }
        // A typed remainder would have to admit every named field as well.
        if matches!(extra, Some(Value::Bool(true) | Value::Object(_))) {
            let _ = writeln!(text, "{}[key: string]: unknown;", "  ".repeat(depth + 1));
        }
        let _ = write!(text, "{}}}", "  ".repeat(depth));
        Ok(text)
    }
}

fn target<'a>(reference: &str, root: &'a Value) -> Result<&'a Value, String> {
    reference
        .strip_prefix('#')
        .and_then(|pointer| root.pointer(pointer))
        .ok_or_else(|| "its schema has an unresolved reference".into())
}

/// The schema with everything it refers to, as comparable text.
fn closure(body: &Value, root: &Value) -> Result<String, String> {
    fn references<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
        match value {
            Value::Object(object) => {
                if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                    found.push(reference);
                }
                object.values().for_each(|value| references(value, found));
            }
            Value::Array(values) => values.iter().for_each(|value| references(value, found)),
            _ => {}
        }
    }
    let mut seen = BTreeMap::new();
    let mut pending = Vec::new();
    references(body, &mut pending);
    while let Some(reference) = pending.pop() {
        if !seen.contains_key(reference) {
            let target = target(reference, root)?;
            seen.insert(reference, sorted(target).to_string());
            references(target, &mut pending);
        }
    }
    Ok(format!("{}\n{seen:?}", sorted(body)))
}

fn union(mut variants: Vec<String>) -> String {
    let mut seen = BTreeSet::new();
    variants.retain(|variant| seen.insert(variant.clone()));
    if variants.is_empty() {
        return "never".into();
    }
    variants.join(" | ")
}

fn quoted(text: &str) -> String {
    Value::String(text.into()).to_string()
}

fn key(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || matches!(first, '_' | '$'))
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'));
    if plain {
        name.into()
    } else {
        quoted(name)
    }
}

fn pascal(name: &str) -> String {
    let mut result = String::new();
    for word in name.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut letters = word.chars();
        if let Some(first) = letters.next() {
            result.push(first.to_ascii_uppercase());
            result.push_str(letters.as_str());
        }
    }
    if !result.starts_with(|first: char| first.is_ascii_alphabetic()) {
        result.insert_str(0, "Type");
    }
    result
}

fn comment(text: &mut String, description: Option<&str>, depth: usize) {
    let Some(description) = description.filter(|text| !text.trim().is_empty()) else {
        return;
    };
    let indent = "  ".repeat(depth);
    let safe = description.replace("*/", "*\\/");
    let lines: Vec<_> = safe.lines().map(str::trim_end).collect();
    if let [line] = lines[..] {
        let _ = writeln!(text, "{indent}/** {line} */");
        return;
    }
    let _ = writeln!(text, "{indent}/**");
    for line in lines {
        let _ = writeln!(text, "{}", format!("{indent} * {line}").trim_end());
    }
    let _ = writeln!(text, "{indent} */");
}

#[cfg(test)]
mod tests {
    use super::*;
    use apikit::{operations::*, prelude::*, JsonSchema};
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    /// A place on the board.
    #[derive(Serialize, Deserialize, JsonSchema, ApiModel)]
    #[schemars(crate = "apikit::schemars")]
    struct Place {
        /// Counted from the top.
        row: u32,
        #[serde(default)]
        label: String,
        next: Option<Box<Place>>,
    }

    #[derive(Serialize, JsonSchema)]
    #[schemars(crate = "apikit::schemars")]
    #[serde(tag = "kind", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Change {
        Moved { from: Place, to: Place },
        Removed,
    }

    #[derive(Serialize, JsonSchema)]
    #[schemars(crate = "apikit::schemars")]
    #[serde(rename_all = "kebab-case")]
    #[allow(dead_code)]
    enum Level {
        VeryLow,
        High,
    }

    #[derive(Serialize, JsonSchema)]
    #[schemars(crate = "apikit::schemars")]
    struct Report {
        #[serde(rename = "top-level")]
        top: Level,
        pair: (u8, bool),
        by_name: std::collections::BTreeMap<String, Vec<Change>>,
    }

    fn api() -> Api {
        let operation = |name: &str, path: &str| {
            Operation::new(name, Access::Public).http(HttpMethod::Post, path, 200)
        };
        Api::new("Board").operations(
            Operations::new()
                .add(operation("place.move", "/move"), |_, place: Place| async {
                    Ok(place)
                })
                .add(
                    operation("report", "/report").summary("The whole board"),
                    |_, ()| async { Err::<Report, _>(ApiError::internal()) },
                )
                .add(
                    operation("any", "/any"),
                    |_, value: serde_json::Value| async { Ok(value) },
                )
                .add(Operation::new("inner", Access::Public), |_, ()| async {
                    Ok(())
                }),
        )
    }

    #[test]
    fn types_follow_both_directions_of_the_rust_types() {
        let text = typescript(&api(), false).unwrap();
        for expected in [
            "/** A place on the board. */\nexport type Place = {\n  label?: string;\n  next?: Place | null;\n  /** Counted from the top. */\n  row: number;\n};",
            // Written, the defaulted field is always present.
            "export type PlaceOutput = {\n  label: string;\n",
            "next: PlaceOutput | null",
            "export type Level = \"very-low\" | \"high\";",
            "  \"top-level\": Level;",
            "  pair: [number, boolean];",
            "  by_name: Record<string, Array<Change>>;",
            "kind: \"moved\";",
            "  \"any\": { input: unknown; output: unknown };",
            "  /** The whole board */\n  \"report\": { input: undefined; output: Report };",
        ] {
            assert!(text.contains(expected), "{expected}\n---\n{text}");
        }
        // Not reachable from outside; and nothing speaks the message format.
        assert!(!text.contains("inner") && !text.contains("class OperationClient"));
        assert_eq!(text, typescript(&api(), true).unwrap());
    }

    #[test]
    fn different_types_of_one_name_stay_apart_and_comments_cannot_end_early() {
        let mut types = Types::default();
        let one = json!({"title": "Row", "type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"], "description": "x */ y"});
        let two = json!({"title": "Row", "type": "object", "properties": {"b": {"$ref": "#/$defs/Cell"}}, "$defs": {"Cell": {"type": "integer"}}});
        let three = json!({"title": "Row", "type": "object", "properties": {"b": {"$ref": "#/$defs/Cell"}}, "$defs": {"Cell": {"type": "string"}}});
        assert_eq!(types.root(&one, "Input").unwrap(), "Row");
        assert_eq!(types.root(&two, "Input").unwrap(), "RowInput");
        assert_eq!(types.root(&three, "Input").unwrap(), "RowInput2");
        assert_eq!(types.root(&two, "Output").unwrap(), "RowInput");
        assert!(types.declarations["Row"].contains("x *\\/ y"));
        assert!(types
            .root(&json!({"$ref": "https://elsewhere"}), "Input")
            .is_err());
    }
}
