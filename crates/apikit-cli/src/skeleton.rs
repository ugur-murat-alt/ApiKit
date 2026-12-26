//! Empty test cases for what no case covers, and readable differences.
use crate::{inputs::CALL, runner::Catalog, TestFixture};
use apikit::Access;
use serde::Deserialize;
use serde_json::{json, value::RawValue, Map, Value};
use std::collections::BTreeSet;

/// Stands for a value only the author knows. It is valid in a path as well.
pub(crate) const PLACEHOLDER: &str = "FILL_IN";
const MAX_LINES: usize = 200;

/// Whether a case still holds a placeholder, whatever its `skip` says.
pub(crate) fn unfilled(case: &TestFixture) -> bool {
    fn within(value: &Value) -> bool {
        match value {
            Value::String(text) => text == PLACEHOLDER,
            Value::Array(values) => values.iter().any(within),
            Value::Object(object) => object.values().any(within),
            _ => false,
        }
    }
    case.request
        .path
        .split('/')
        .any(|segment| segment == PLACEHOLDER)
        || case.request.body.as_ref().is_some_and(within)
        || case
            .request
            .then
            .iter()
            .any(|call| call.operation == PLACEHOLDER || within(&call.input))
}

/// The text of an empty case for the generated case `id`, unless its request
/// cannot be written in a file.
pub(crate) fn of(id: &str, catalog: &Catalog, taken: &BTreeSet<String>) -> Option<String> {
    let (method, number) = id.strip_prefix("smoke.")?.split_once('.')?;
    let index = number.parse::<usize>().ok()?.checked_sub(1)?;
    let operation = method == CALL;
    let endpoint = if operation {
        catalog.operations.get(index)?
    } else {
        catalog.http.get(index)?
    };
    let contract = &endpoint.contract;
    if contract.protocol_transition || contract.request_bytes.is_some() {
        return None;
    }
    let path = if operation {
        endpoint.path.clone()
    } else {
        endpoint
            .path
            .split('/')
            .map(|segment| {
                if segment.contains('{') {
                    PLACEHOLDER
                } else {
                    segment
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    };
    let base: String = format!("{method}:{}", endpoint.path)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._:-/{}".contains(*c))
        .take(120)
        .collect();
    let mut name = base.clone();
    let mut attempt = 2;
    while taken.contains(&name) {
        name = format!("{base}.{attempt}");
        attempt += 1;
    }
    // A connection has its own access rule, whatever the operation says.
    let socket = catalog
        .http
        .iter()
        .find(|socket| operation && catalog.socket.as_ref() == Some(&socket.path));
    let skip = if [Some(endpoint), socket]
        .iter()
        .flatten()
        .any(|endpoint| endpoint.access != Access::Public)
    {
        "fill in the request and its credential headers, then delete this line"
    } else {
        "fill in the request, then delete this line"
    };
    let mut lines = vec![
        "{".to_owned(),
        format!("  \"id\": {},", json!(name)),
        format!("  \"skip\": {},", json!(skip)),
    ];
    let mut request = format!(
        "  \"request\": {{\"method\": {}, \"path\": {}",
        json!(method),
        json!(path)
    );
    if let Some(schema) = &contract.request_schema {
        let body = serde_json::to_string_pretty(&sample(schema, schema, 0)).ok()?;
        request.push_str(", \"body\": ");
        request.push_str(&body.replace('\n', "\n  "));
    }
    let follows = if operation {
        catalog.live.contains(&endpoint.path)
    } else {
        catalog.streams.contains(&endpoint.path)
    };
    if follows {
        // What causes an event is another operation, which only the author knows.
        request.push_str(&format!(
            ",\n    \"then\": [{{\"operation\": {0}, \"input\": {0}}}], \"events\": 1",
            json!(PLACEHOLDER)
        ));
    }
    request.push_str("},");
    lines.push(request);
    lines.push(format!("  \"expected\": {}", endpoint.success));
    lines.push("}".into());
    Some(lines.join("\n"))
}

/// The required members with a placeholder for each value. Enumerations and
/// constants keep their first value, because the schema knows it.
fn sample(schema: &Value, root: &Value, depth: usize) -> Value {
    let unknown = || json!(PLACEHOLDER);
    if depth > 8 {
        return unknown();
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        return reference
            .strip_prefix('#')
            .and_then(|pointer| root.pointer(pointer))
            .map_or_else(unknown, |target| sample(target, root, depth + 1));
    }
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    for key in ["enum", "oneOf", "anyOf", "allOf"] {
        if let Some(first) = schema.get(key).and_then(|values| values.get(0)) {
            if key == "enum" {
                return first.clone();
            }
            let mut value = sample(first, root, depth + 1);
            // Members beside the variants belong to every variant.
            if let (Some(value), Value::Object(shared)) =
                (value.as_object_mut(), members(schema, root, depth))
            {
                value.extend(shared);
            }
            return value;
        }
    }
    let kind = match schema.get("type") {
        Some(Value::Array(kinds)) => kinds.first().and_then(Value::as_str),
        kind => kind.and_then(Value::as_str),
    };
    match kind {
        Some("object") => members(schema, root, depth),
        Some("array") => match schema.get("items") {
            Some(items) => json!([sample(items, root, depth + 1)]),
            None => json!([]),
        },
        _ => unknown(),
    }
}

fn members(schema: &Value, root: &Value, depth: usize) -> Value {
    let mut object = Map::new();
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let value = schema
            .get("properties")
            .and_then(|properties| properties.get(name))
            .map_or_else(
                || json!(PLACEHOLDER),
                |property| sample(property, root, depth + 1),
            );
        object.insert(name.into(), value);
    }
    Value::Object(object)
}

/// The fixture file with the cases appended. Everything already in it stays as
/// it is, byte for byte.
pub(crate) fn insert(text: Option<&str>, cases: &[String]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Document<'a> {
        #[serde(borrow)]
        cases: &'a RawValue,
    }
    let added = cases
        .iter()
        .map(|case| format!("    {}", case.replace('\n', "\n    ")))
        .collect::<Vec<_>>()
        .join(",\n");
    let Some(text) = text else {
        if cases.is_empty() {
            return Ok("{\n  \"fixture_version\": 1,\n  \"cases\": []\n}\n".into());
        }
        return Ok(format!(
            "{{\n  \"fixture_version\": 1,\n  \"cases\": [\n{added}\n  ]\n}}\n"
        ));
    };
    let document: Document<'_> =
        serde_json::from_str(text).map_err(|_| "the fixture file is not valid")?;
    let list = document.cases.get();
    let items: Vec<&RawValue> =
        serde_json::from_str(list).map_err(|_| "the fixture file has no list of cases")?;
    // `list` borrows from `text`, so its place is known without a search.
    let start = list.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + list.len() - 1;
    let head = text[..end].trim_end();
    let separator = if items.is_empty() { "" } else { "," };
    Ok(format!("{head}{separator}\n{added}\n  {}", &text[end..]))
}

/// Changed lines with two lines around them. Long results are cut.
pub(crate) fn difference(before: &str, after: &str) -> String {
    let old: Vec<_> = before.lines().collect();
    let new: Vec<_> = after.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    let mut lines: Vec<(char, &str)> = old[..start].iter().map(|line| (' ', *line)).collect();
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        // Too large to align; the whole block is replaced.
        lines.extend(a.iter().map(|line| ('-', *line)));
        lines.extend(b.iter().map(|line| ('+', *line)));
    } else {
        // Length of the longest common subsequence of every pair of tails.
        let width = b.len() + 1;
        let mut common = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                common[i * width + j] = if a[i] == b[j] {
                    common[(i + 1) * width + j + 1] + 1
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                lines.push((' ', a[i]));
                i += 1;
                j += 1;
            } else if i < a.len()
                && (j == b.len() || common[(i + 1) * width + j] >= common[i * width + j + 1])
            {
                lines.push(('-', a[i]));
                i += 1;
            } else {
                lines.push(('+', b[j]));
                j += 1;
            }
        }
    }
    lines.extend(old[old.len() - end..].iter().map(|line| (' ', *line)));
    let near = |index: usize| {
        lines[index.saturating_sub(2)..(index + 3).min(lines.len())]
            .iter()
            .any(|(mark, _)| *mark != ' ')
    };
    let mut result = Vec::new();
    let mut gap = false;
    for (index, (mark, line)) in lines.iter().enumerate() {
        if near(index) {
            if gap && !result.is_empty() {
                result.push("  ...".to_owned());
            }
            gap = false;
            result.push(format!("{mark} {line}"));
        } else {
            gap = true;
        }
    }
    if result.len() > MAX_LINES {
        let rest = result.len() - MAX_LINES;
        result.truncate(MAX_LINES);
        result.push(format!("  ... {rest} more lines"));
    }
    result.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserting_a_case_keeps_every_existing_byte() {
        let text = "{\n  \"note_order\": 1, \"cases\": [\n    {\"id\": \"b\",   \"a\": \"]\"}\n  ],\n  \"z\": 1 }\n";
        let result = insert(Some(text), &["{\n  \"id\": \"new\"\n}".into()]).unwrap();
        assert_eq!(
            result,
            "{\n  \"note_order\": 1, \"cases\": [\n    {\"id\": \"b\",   \"a\": \"]\"},\n    {\n      \"id\": \"new\"\n    }\n  ],\n  \"z\": 1 }\n"
        );
        let empty = insert(Some("{\"cases\": []}"), &["{}".into()]).unwrap();
        assert_eq!(empty, "{\"cases\": [\n    {}\n  ]}");
        assert!(serde_json::from_str::<Value>(&insert(None, &["{}".into()]).unwrap()).is_ok());
        assert!(insert(Some("{\"cases\": 1}"), &[]).is_err());
        assert!(insert(Some("not json"), &[]).is_err());
    }

    #[test]
    fn a_difference_shows_only_what_changed_and_its_surroundings() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        let after = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk";
        assert_eq!(
            difference(before, after),
            "  a\n- b\n+ B\n  c\n  d\n  ...\n  i\n  j\n+ k"
        );
        assert_eq!(difference(before, before), "");
        let long = "x\n".repeat(500);
        assert!(difference("", &long).ends_with("  ... 300 more lines"));
    }

    #[test]
    fn a_sample_has_the_required_members_and_ends_on_recursive_schemas() {
        let schema = json!({
            "type": "object", "required": ["kind", "tree", "count"],
            "properties": {
                "kind": {"enum": ["first", "second"]}, "tree": {"$ref": "#/$defs/Tree"},
                "count": {"type": "integer"}, "optional": {"type": "string"},
            },
            "$defs": {"Tree": {"type": "object", "required": ["child"], "properties": {"child": {"$ref": "#/$defs/Tree"}}}},
        });
        let value = sample(&schema, &schema, 0);
        assert_eq!(value["kind"], "first");
        assert_eq!(value["count"], PLACEHOLDER);
        assert!(value.get("optional").is_none());
        assert!(value.pointer("/tree/child").is_some());
    }
}
