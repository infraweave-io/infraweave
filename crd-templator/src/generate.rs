use env_defs::ModuleManifest;
use tera::{Context, Result as TeraResult, Tera};

pub fn generate_crd_from_module(module: &ModuleManifest) -> TeraResult<String> {
    let mut tera = Tera::default();
    tera.add_raw_template(
        "module_crd_template.yaml",
        include_str!("../templates/module_crd_template.yaml"),
    )?;

    let singular = module.spec.module_name.to_lowercase();
    let plural = format!("{}s", singular);

    let mut context = Context::new();
    // TODO: use context.insert("group", &module.spec.group);
    context.insert("group", "infraweave.io");
    context.insert("plural", &plural);
    context.insert("kind", &module.spec.module_name);
    context.insert("listKind", &format!("{}List", &module.spec.module_name));
    context.insert("singular", &singular);

    // Dynamically adding parameters to the context
    // let params: Vec<_> = module
    //     .spec
    //     .parameters // TODO: To fix
    //     .iter()
    //     .map(|p| {
    //         let mut prop = serde_json::Map::new();
    //         prop.insert(
    //             "name".to_string(),
    //             serde_json::Value::String(p.name.clone()),
    //         );
    //         prop.insert(
    //             "type".to_string(),
    //             serde_json::Value::String(p.type_.clone()),
    //         );
    //         serde_json::Value::Object(prop)
    //     })
    //     .collect();
    // context.insert("parameters", &params);

    tera.render("module_crd_template.yaml", &context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crd_is_valid_yaml_with_module_names() {
        let module: ModuleManifest = serde_yaml::from_str(include_str!(
            "../../integration-tests/modules/nginx-ingress/module.yaml"
        ))
        .unwrap();

        let crd: serde_yaml::Value =
            serde_yaml::from_str(&generate_crd_from_module(&module).unwrap()).unwrap();

        let kind = module.spec.module_name.as_str();
        let singular = kind.to_lowercase();
        assert_eq!(
            crd["metadata"]["name"],
            format!("{singular}s.infraweave.io").as_str()
        );
        assert_eq!(crd["spec"]["group"], "infraweave.io");
        let names = &crd["spec"]["names"];
        assert_eq!(names["kind"], kind);
        assert_eq!(names["listKind"], format!("{kind}List").as_str());
        assert_eq!(names["plural"], format!("{singular}s").as_str());
        assert_eq!(names["singular"], singular.as_str());
    }
}
