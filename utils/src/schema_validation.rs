use jsonschema::Draft;
use std::error::Error;

pub fn validate_module_schema(module_yaml: &str) -> Result<(), Box<dyn Error>> {
    let schema_yaml_value: serde_yaml::Value = serde_yaml::from_str(MODULE_SCHEMA_MANIFEST)?;
    let input_manifest: serde_yaml::Value =
        serde_yaml::from_str(module_yaml).expect("Could not parse module yaml");
    validate_schema(input_manifest, schema_yaml_value)
}

pub fn validate_policy_schema(module_yaml: &str) -> Result<(), Box<dyn Error>> {
    let schema_yaml_value: serde_yaml::Value = serde_yaml::from_str(POLICY_SCHEMA_MANIFEST)?;
    let input_manifest: serde_yaml::Value =
        serde_yaml::from_str(module_yaml).expect("Could not parse policy yaml");
    validate_schema(input_manifest, schema_yaml_value)
}

pub fn validate_schema(
    input_manifest: serde_yaml::Value,
    schema: serde_yaml::Value,
) -> Result<(), Box<dyn Error>> {
    let schema_json_value = serde_json::to_value(&schema)?;

    let compiled_schema = jsonschema::options()
        .with_draft(Draft::Draft7)
        .build(&schema_json_value)
        .expect("Invalid JSON Schema");

    let manifest_json_value = serde_json::to_value(&input_manifest)?;

    if compiled_schema.is_valid(&manifest_json_value) {
        println!("Schema validation succeeded");
        Ok(())
    } else {
        for error in compiled_schema.iter_errors(&manifest_json_value) {
            println!("Schema validation error: {}", error);
        }
        Err("Schema validation failed".into())
    }
}

const MODULE_SCHEMA_MANIFEST: &str = r#"
type: object
properties:
  apiVersion:
    type: string
  kind:
    type: string
  metadata:
    type: object
    properties:
      name:
        type: string
    required:
      - name
  spec:
    type: object
    properties:
      moduleName:
        type: string
      version:
        type: string
      description:
        type: string
      reference:
        type: string
    required:
      - moduleName
      - description
      - reference
required:
  - apiVersion
  - kind
  - metadata
  - spec
"#;

const POLICY_SCHEMA_MANIFEST: &str = r#"
type: object
properties:
  apiVersion:
    type: string
  kind:
    type: string
  metadata:
    type: object
    properties:
      name:
        type: string
    required:
      - name
  spec:
    type: object
    properties:
      policyName:
        type: string
      version:
        type: string
      description:
        type: string
      reference:
        type: string
      data:
        type: object
    required:
      - policyName
      - version
      - description
      - reference
      - data
required:
  - apiVersion
  - kind
  - metadata
  - spec
"#;

#[cfg(test)]
mod tests {
    use regorus::{Engine, Value};

    /// Evaluates `json.match_schema({"a": 1}, schema)` as a policy would.
    fn match_schema_in_policy(schema: &str) -> anyhow::Result<Value> {
        let mut engine = Engine::new();
        let policy = format!("package test\nresult := json.match_schema({{\"a\": 1}}, {schema})\n");
        engine.add_policy("test.rego".to_string(), policy)?;
        engine.eval_rule("data.test.result".to_string())
    }

    #[test]
    fn policy_can_match_inline_schema() {
        let result = match_schema_in_policy(r#"{"type": "object"}"#).unwrap();
        assert_eq!(result[0], Value::Bool(true));
    }

    /// Policies must not read local files or reach the network through `$ref`.
    /// Guards against a dependency turning on jsonschema's `resolve-*` features.
    #[test]
    fn policy_cannot_load_external_schema() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), r#"{"type": "object"}"#).unwrap();

        let references = [
            (format!("file://{}", file.path().display()), "resolve-file"),
            ("http://127.0.0.1:1/schema.json".to_string(), "resolve-http"),
        ];
        for (reference, feature) in references {
            let error = match_schema_in_policy(&format!(r#"{{"$ref": "{reference}"}}"#))
                .expect_err("external schema should be refused")
                .to_string();
            assert!(error.contains(feature), "{reference}: {error}");
        }
    }
}
