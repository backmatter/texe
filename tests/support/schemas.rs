//! Validation against the published schemas, which refer to each other.

const SHARED: [&str; 3] = [
    include_str!("../../schemas/texe.diagnostic.schema.json"),
    include_str!("../../schemas/texe.build-report.schema.json"),
    include_str!("../../schemas/texe.error.schema.json"),
];

/// What is wrong with `value`, if it does not follow the schema.
pub(crate) fn check(schema: &str, value: &serde_json::Value) -> Result<(), String> {
    let read = |text| serde_json::from_str::<serde_json::Value>(text).expect("schema is JSON");
    let mut registry = jsonschema::Registry::new();
    for shared in SHARED.map(read) {
        let id = shared["$id"].as_str().expect("schema ID").to_string();
        registry = registry.add(id, shared).expect("schema ID");
    }
    let registry = registry.prepare().expect("schemas refer to each other");
    let schema = read(schema);
    let validator = jsonschema::draft202012::options()
        .with_registry(&registry)
        .build(&schema)
        .expect("schema");
    validator.validate(value).map_err(|error| error.to_string())
}
