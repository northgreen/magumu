//! 给UI展示器的只读工具绑定，不暴露execute，保持界面组件不能获得agent控制服务的边界
use super::*;
use next_agent::ToolSpec;
pub fn interface(spec: &ToolSpec) -> String {
    contract(spec).interface.key()
}
pub fn contract(spec: &ToolSpec) -> Contract {
    let encoded = spec
        .name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Contract {
        interface: id(&format!("tool_binding_{encoded}_{}", spec.generation)),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "describe".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    }
}
pub(super) async fn ensure(
    app: &Application,
    root: &GuestContext,
    directory: &Directory,
    specs: Vec<ToolSpec>,
) -> Result<()> {
    for spec in specs {
        let name = interface(&spec);
        if directory.bindings.borrow().contains(&name) {
            continue;
        }
        let dependency = next_agent::components::tool::contract(&spec)
            .interface
            .key();
        if app.provider(&dependency).await.map_err(bridge)?.is_none() {
            continue;
        }
        let descriptor = contract(&spec);
        let description = serde_json::to_string(&spec)?;
        app.provide_in(
            root,
            descriptor.clone(),
            vec![dependency],
            move |owner, executor| {
                let descriptor = descriptor.clone();
                let description = description.clone();
                Box::pin(async move {
                    Object::export(&executor, owner, descriptor, move |_, _, _| {
                        let description = description.clone();
                        Box::pin(async move { Ok(Effect::read(Value::String(description))) })
                    })
                })
            },
        )
        .await
        .map_err(bridge)?;
        directory.bindings.borrow_mut().insert(name);
    }
    Ok(())
}
