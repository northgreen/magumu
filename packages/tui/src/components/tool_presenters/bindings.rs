//! 给UI展示器的只读工具绑定，不暴露execute，保持界面组件不能获得agent控制服务的边界
use super::*;
use magumu_session_api::ToolSpec;
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{Method, Shape};
    #[test]
    fn generated_readonly_binding_keeps_runtime_identity_and_previous_contract()
    {
        let spec = ToolSpec {
            default_policy: None,
            name: "fs.read".into(),
            description: "read".into(),
            input: serde_json::json!({"type":"object"}),
            output: serde_json::json!({"type":"object"}),
            generation: 7,
            permission: magumu_session_api::Permission::Read,
            parallel: true,
        };
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "tool_binding_66732e72656164_7".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "describe".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            )]),
        };
        previous.interface.major = 2;
        previous.methods.get_mut("describe").unwrap().output =
            ToolSpec::shape(&mut previous.types);
        assert_eq!(
            contract(&spec).fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
/// 宿主签发的工具描述门面；Object来源与原提供者绑定，不导出execute
pub struct ReadOnlyToolBinding {
    description: ToolSpec,
}
#[component_interface(
    namespace = "ui",
    name = "tool_binding_template",
    version = 2
)]
impl ReadOnlyToolBinding {
    /// 克隆原工具描述，不执行工具、不重新发现同名提供者
    pub fn describe(&self) -> composition_compat::Result<ToolSpec> {
        Ok(self.description.clone())
    }
}
/// 返回按工具名UTF-8十六进制及generation隔离的稳定接口名
pub fn interface(spec: &ToolSpec) -> String {
    contract(spec).interface.key()
}
/// 为原工具代次生成只读describe契约；形状相同不代替Object真实来源校验
pub fn contract(spec: &ToolSpec) -> Contract {
    let encoded = spec
        .name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    ReadOnlyToolBinding::contract_at(id(&format!(
        "tool_binding_{encoded}_{}",
        spec.generation
    )))
}
pub(super) async fn ensure(
    app: &Application,
    root: &GuestContext,
    directory: &Directory,
    specs: Vec<ToolSpec>,
) -> Result<()> {
    // 首屏准备与 Agent 接入共享目录，检查和安装须作为同一次提交。
    let _install = directory.binding_install.lock().await;
    for spec in specs {
        let name = interface(&spec);
        if directory.bindings.borrow().contains(&name) {
            continue;
        }
        let dependency = magumu_session_api::components::tool::contract(&spec)
            .interface
            .key();
        if app.provider(&dependency).await.map_err(bridge)?.is_none() {
            continue;
        }
        let descriptor = contract(&spec);
        app.install_in::<ReadOnlyBindingAssembly>(
            root,
            ReadOnlyBindingAssemblyInputs { descriptor, spec },
        )
        .await
        .map_err(bridge)?;
        directory.bindings.borrow_mut().insert(name);
    }
    Ok(())
}
#[derive(composition_host::Component)]
#[component(contracts=vec![inputs.descriptor.clone()],exports=export_readonly_binding)]
struct ReadOnlyBindingAssembly {
    #[inject(identity=magumu_session_api::components::tool::contract(&inputs.spec).interface)]
    _tool: magumu_session_api::components::tool::ToolServiceClient,
    #[input]
    descriptor: Contract,
    #[input]
    spec: ToolSpec,
}
fn export_readonly_binding(
    instance: Rc<ReadOnlyBindingAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let description = instance.spec.clone();
    let object = Rc::new(ReadOnlyToolBinding { description }).export_owned(
        &executor,
        owner.core_owner(),
        instance.descriptor.interface.clone(),
    )?;
    Ok(vec![object])
}
