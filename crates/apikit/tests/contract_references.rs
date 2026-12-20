use apikit_rs::{Access, Api, Contract, Endpoint, HttpMethod};
use serde_json::{json, Value};

fn endpoint(path: &str, schema: Value) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
        .contract(Contract::default().response_json(schema))
}

fn body<'a>(specification: &'a Value, path: &str, method: &str, status: &str) -> &'a Value {
    &specification["paths"][path][method]["responses"][status]["content"]["application/json"]
        ["schema"]
}

fn resolve<'a>(specification: &'a Value, schema: &Value) -> &'a Value {
    let reference = schema["$ref"].as_str().expect("schema reference");
    let name = reference
        .strip_prefix("#/components/schemas/")
        .expect("direct component reference");
    assert!(
        !name.contains('/'),
        "references must not point inside another schema"
    );
    assert!(
        name.len() <= 104,
        "component names must not create unbounded filenames"
    );
    assert!(name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
    specification
        .pointer(reference.strip_prefix('#').unwrap())
        .expect("resolvable component")
}

fn child_schema() -> Value {
    json!({
        "title":"Envelope", "type":"object", "required":["child"],
        "properties":{"child":{"$ref":"#/$defs/Child", "description":"Sibling annotation", "maxProperties":2}},
        "$defs":{
            "Child":{"title":"Child", "type":"object", "properties":{"id":{"type":"integer"}}},
            "Unused":{"type":"string"}
        },
        "examples":[{"$ref":"literal instance data", "$defs":{"remain":"unchanged"}}],
        "default":{"$ref":"literal default"}
    })
}

#[test]
fn export_hoists_refs_and_preserves_siblings_annotations_and_registry_roots() {
    let schema = child_schema();
    let contract = Contract::default()
        .request_json(schema.clone())
        .response_json(schema.clone());
    let api = Api::new("hoisting").route(
        Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(contract),
        || async {},
    );
    let specification = api.openapi().unwrap();
    let response = body(&specification, "/items", "post", "200");
    let request = &specification["paths"]["/items"]["post"]["requestBody"]["content"]
        ["application/json"]["schema"];
    for exported in [request, response] {
        assert!(exported.get("$defs").is_none());
        assert_eq!(exported["title"], "Envelope");
        assert_eq!(exported["examples"], schema["examples"]);
        assert_eq!(exported["default"], schema["default"]);
        let child = &exported["properties"]["child"];
        assert_eq!(child["description"], "Sibling annotation");
        assert_eq!(child["maxProperties"], 2);
        assert_eq!(
            resolve(&specification, child)["properties"]["id"]["type"],
            "integer"
        );
    }
    // Identical titles in different request/response scopes do not overwrite.
    assert_ne!(
        request["properties"]["child"]["$ref"],
        response["properties"]["child"]["$ref"]
    );
    assert_eq!(
        specification["components"]["schemas"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    let registered = api.endpoints();
    assert_eq!(
        registered[0].contract.request_schema.as_ref(),
        Some(&schema)
    );
    assert_eq!(
        registered[0].contract.response_schema.as_ref(),
        Some(&schema)
    );
}

#[test]
fn recursive_root_and_definition_descendants_become_direct_resolvable_components() {
    let schema = json!({
        "title":"Node", "type":"object",
        "properties":{
            "next":{"anyOf":[{"type":"null"},{"$ref":"#"}]},
            "code":{"$ref":"#/definitions/Holder/properties/code", "maxLength":20}
        },
        "definitions":{"Holder":{"type":"object", "properties":{"code":{"type":"string", "minLength":3}}}}
    });
    let specification = Api::new("recursive")
        .route(endpoint("/nodes", schema), || async {})
        .openapi()
        .unwrap();
    let root = body(&specification, "/nodes", "get", "200");
    assert!(root.get("definitions").is_none());
    let next = &root["properties"]["next"]["anyOf"][1];
    let recursive = resolve(&specification, next);
    assert_eq!(
        recursive["properties"]["next"]["anyOf"][1]["$ref"],
        next["$ref"]
    );
    assert!(recursive.get("definitions").is_none());
    let code = &root["properties"]["code"];
    assert_eq!(code["maxLength"], 20);
    assert_eq!(resolve(&specification, code)["minLength"], 3);
    assert_eq!(
        specification["components"]["schemas"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn path_and_query_parameters_do_not_reference_nested_schema_locations() {
    let path = json!({
        "type":"object", "properties":{"id":{"$ref":"#/$defs/Id"}},
        "$defs":{"Id":{"type":"integer", "minimum":1}}
    });
    let query = json!({
        "type":"object", "required":["order"],
        "properties":{"order":{"$ref":"#/$defs/Order"},"term":{"type":"string"}},
        "$defs":{"Order":{"type":"string", "enum":["asc","desc"]}}
    });
    let contract = Contract::default().path_model(path).query(query.clone());
    let api = Api::new("parameters").route(
        Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200).contract(contract),
        || async {},
    );
    let specification = api.openapi().unwrap();
    let parameters = specification["paths"]["/items/{id}"]["get"]["parameters"]
        .as_array()
        .unwrap();
    let id = parameters
        .iter()
        .find(|parameter| parameter["name"] == "id")
        .unwrap();
    let order = parameters
        .iter()
        .find(|parameter| parameter["name"] == "order")
        .unwrap();
    let term = parameters
        .iter()
        .find(|parameter| parameter["name"] == "term")
        .unwrap();
    assert_eq!(resolve(&specification, &id["schema"])["minimum"], 1);
    assert_eq!(order["schema"]["enum"], json!(["asc", "desc"]));
    assert_eq!(order["schema"]["type"], "string");
    assert!(order["schema"].get("$ref").is_none());
    assert_eq!(order["required"], true);
    assert_eq!(term["required"], false);
    assert_eq!(term["schema"], json!({"type":"string"}));
    assert_eq!(
        api.endpoints()[0].contract.query_schema.as_ref(),
        Some(&query)
    );
}

#[test]
fn parameter_order_ignores_schema_property_order_without_reordering_schema_arrays() {
    fn query_schema(order: [&str; 2]) -> Value {
        let mut properties = serde_json::Map::new();
        for name in order {
            let schema = match name {
                "alpha" => json!({"type":"string", "maxLength":32}),
                "zeta" => json!({"type":"string", "enum":["zeta", "alpha"]}),
                _ => unreachable!(),
            };
            properties.insert(name.to_owned(), schema);
        }
        json!({"type":"object", "required":["zeta"], "properties":properties})
    }

    let response = json!({
        "type":"array", "prefixItems":[{"type":"string"},{"type":"integer"}],
        "minItems":2, "maxItems":2
    });
    let export = |order| {
        let query = query_schema(order);
        let mut path = query.clone();
        path["required"] = json!(["zeta", "alpha"]);
        let api = Api::new("parameter order").route(
            Endpoint::new(
                HttpMethod::Get,
                "/items/{zeta}/{alpha}",
                Access::Public,
                200,
            )
            .contract(
                Contract::default()
                    .path_model(path)
                    .query(query.clone())
                    .response_json(response.clone()),
            ),
            || async {},
        );
        let document = api.openapi().unwrap();
        assert_eq!(api.endpoints()[0].contract.query_schema, Some(query));
        document
    };
    // This exercises genuinely different map insertion orders when
    // serde_json/preserve_order is enabled, including by another dependency.
    let first = export(["zeta", "alpha"]);
    let second = export(["alpha", "zeta"]);
    assert_eq!(first, second);
    let parameters = first["paths"]["/items/{zeta}/{alpha}"]["get"]["parameters"]
        .as_array()
        .unwrap();
    let names: Vec<_> = parameters
        .iter()
        .map(|parameter| {
            (
                parameter["in"].as_str().unwrap(),
                parameter["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("path", "zeta"),
            ("path", "alpha"),
            ("query", "alpha"),
            ("query", "zeta")
        ]
    );
    assert_eq!(parameters[2]["required"], false);
    assert_eq!(parameters[3]["required"], true);
    assert_eq!(parameters[3]["schema"]["enum"], json!(["zeta", "alpha"]));
    assert_eq!(
        body(&first, "/items/{zeta}/{alpha}", "get", "200")["prefixItems"],
        response["prefixItems"]
    );
}

#[test]
fn optional_referenced_query_scalars_and_enums_export_as_bounded_wire_values() {
    let query = json!({
        "type":"object", "properties":{
            "cursor":{"anyOf":[{"$ref":"#/$defs/Alias"},{"type":"null"}], "default":null},
            "sort":{"$ref":"#/$defs/Sort", "default":"asc", "description":"Sort direction"},
            "count":{"type":["integer","null"], "minimum":1, "maximum":200, "title":"OptionalCount", "default":null}
        },
        "$defs":{
            "Alias":{"$ref":"#/$defs/Cursor"},
            "Cursor":{"title":"CursorToken", "type":"string", "minLength":1, "maxLength":4096, "pattern":"^[A-Za-z0-9_-]+$"},
            "Sort":{"title":"SortDirection", "type":"string", "enum":["asc","desc"]}
        }
    });
    let api = Api::new("wire parameters").route(
        Endpoint::new(HttpMethod::Get, "/query", Access::Public, 200)
            .contract(Contract::default().query(query.clone())),
        || async {},
    );
    let document = api.openapi().unwrap();
    let parameters = document["paths"]["/query"]["get"]["parameters"]
        .as_array()
        .unwrap();
    let parameter = |name: &str| {
        parameters
            .iter()
            .find(|value| value["name"] == name)
            .unwrap()
    };
    assert_eq!(
        parameter("cursor")["schema"],
        json!({"type":"string", "minLength":1, "maxLength":4096, "pattern":"^[A-Za-z0-9_-]+$"})
    );
    assert_eq!(
        parameter("sort")["schema"],
        json!({"type":"string", "enum":["asc","desc"], "default":"asc", "description":"Sort direction"})
    );
    // An already-inline nullable parameter was supported before this change.
    // Do not tighten that published contract while fixing referenced aliases.
    assert_eq!(parameter("count")["schema"], query["properties"]["count"]);
    assert!(parameters.iter().all(|value| value["required"] == false));
    assert_eq!(api.endpoints()[0].contract.query_schema, Some(query));
}

#[test]
fn query_export_does_not_erase_conflicting_constraints_or_expand_recursive_objects() {
    let query = json!({
        "type":"object", "properties":{
            "name":{"$ref":"#/$defs/Name", "maxLength":10},
            "nested":{"$ref":"#/$defs/Node"}
        },
        "$defs":{
            "Name":{"type":"string", "maxLength":20},
            "Node":{"type":"object", "properties":{"next":{"$ref":"#/$defs/Node"}}}
        }
    });
    let document = Api::new("complex query")
        .route(
            Endpoint::new(HttpMethod::Get, "/query", Access::Public, 200)
                .contract(Contract::default().query(query)),
            || async {},
        )
        .openapi()
        .unwrap();
    let parameters = document["paths"]["/query"]["get"]["parameters"]
        .as_array()
        .unwrap();
    let name = parameters
        .iter()
        .find(|value| value["name"] == "name")
        .unwrap();
    assert_eq!(name["schema"]["maxLength"], 10);
    assert_eq!(resolve(&document, &name["schema"])["maxLength"], 20);
    let nested = parameters
        .iter()
        .find(|value| value["name"] == "nested")
        .unwrap();
    let node = resolve(&document, &nested["schema"]);
    assert_eq!(node["type"], "object");
    assert_eq!(node["properties"]["next"]["$ref"], nested["schema"]["$ref"]);
}

#[test]
fn component_keys_and_existing_operations_are_stable_when_other_routes_are_added() {
    let first = Api::new("stable")
        .route(endpoint("/z/items", child_schema()), || async {})
        .openapi()
        .unwrap();
    let second = Api::new("stable")
        .route(endpoint("/a/items", child_schema()), || async {})
        .route(endpoint("/z/items", child_schema()), || async {})
        .openapi()
        .unwrap();
    assert_eq!(first["paths"]["/z/items"], second["paths"]["/z/items"]);
    for (name, schema) in first["components"]["schemas"].as_object().unwrap() {
        assert_eq!(Some(schema), second["components"]["schemas"].get(name));
    }
}

#[test]
fn escaped_definition_names_and_identical_titles_cannot_conflate_distinct_schemas() {
    let title = "Same / model name that is much longer than a filename-friendly prefix";
    let schema = json!({
        "type":"object", "properties":{
            "slash":{"$ref":"#/$defs/a~1b"},
            "tilde":{"$ref":"#/$defs/a~0b"}
        },
        "$defs":{
            "a/b":{"title":title, "type":"integer"},
            "a~b":{"title":title, "type":"string"}
        }
    });
    let specification = Api::new("names")
        .route(endpoint("/names", schema), || async {})
        .openapi()
        .unwrap();
    let properties = &body(&specification, "/names", "get", "200")["properties"];
    assert_ne!(properties["slash"]["$ref"], properties["tilde"]["$ref"]);
    assert_eq!(
        resolve(&specification, &properties["slash"])["type"],
        "integer"
    );
    assert_eq!(
        resolve(&specification, &properties["tilde"])["type"],
        "string"
    );
}

#[test]
fn inline_schemas_without_references_keep_their_model_titles_and_integer_bounds() {
    let schema = json!({
        "title":"NewProduct", "type":"object", "required":["id"],
        "properties":{"id":{"type":"integer", "minimum":0, "maximum":u64::MAX}}
    });
    let specification = Api::new("inline")
        .route(endpoint("/inline", schema.clone()), || async {})
        .openapi()
        .unwrap();
    assert_eq!(body(&specification, "/inline", "get", "200"), &schema);
    assert!(specification["components"]["schemas"]
        .as_object()
        .unwrap()
        .is_empty());
}
