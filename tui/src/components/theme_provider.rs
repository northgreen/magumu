//! 独立配色实现；内容组件只引用组名，不从这个模块导入颜色常量
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Result, Shape, Value,
};
use composition_host::Application;
use std::collections::BTreeMap;
pub const INTERFACE: &str = "ui.theme_provider/v1";
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "theme_provider".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "snapshot".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    }
}
/// 默认配色也是独立core提供者；外部实现可按相同契约替换，不持有theme_control
pub(super) async fn install_default(
    application: &Application,
    parent: &GuestContext,
) -> Result<()> {
    let source=serde_json::json!({
        "palette":{"text":"#dadfd8","background":"#11191c","accent":"#76d7b4","muted":"#849591","user":"#1c2c31","tool":"#172429","error":"#f08080","warning":"#e5b567"},
        "groups":{
            "ui.text":{"kind":"style","foreground":"text"},
            "ui.surface":{"kind":"style","foreground":"text","background":"background"},
            "ui.title":{"kind":"style","foreground":"accent","add":["bold"]},
            "ui.muted":{"kind":"style","foreground":"muted"},
            "user.surface":{"kind":"style","foreground":"text","background":"user"},
            "tool.surface":{"kind":"style","foreground":"text","background":"tool"},
            "tool.title":{"kind":"link","group":"ui.title"},
            "tool.error":{"kind":"link","group":"diagnostic.error"},
            "diagnostic.error":{"kind":"style","foreground":"error"},
            "diagnostic.warning":{"kind":"style","foreground":"warning"}
        }
    }).to_string();
    application
        .provide_in(parent, contract(), vec![], move |owner, executor| {
            let source = source.clone();
            Box::pin(async move {
                Object::export(&executor, owner, contract(), move |_, _, _| {
                    let source = source.clone();
                    Box::pin(async move { Ok(Effect::read(Value::String(source))) })
                })
            })
        })
        .await?;
    Ok(())
}
