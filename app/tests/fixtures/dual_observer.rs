//! 2026：Manager 管理的只读消费者；不创建 Application 或第二套安装器
use composition_compat::{
    Component, Result, component_interface,
    portable::{CallContext, CallEffect},
};
use composition_dual_components::{
    AuditClient, ChildClient, EchoClient, GreeterClient,
};
use std::io::Write;

/// 将显式授予的正式业务调用写到临时证据文件
#[derive(Component)]
#[component(portable, initialize = observe, input_name = "pty.observer.inputs")]
pub struct Observer {
    #[inject]
    echo: EchoClient,
    #[inject]
    greeter: GreeterClient,
    #[inject]
    audit: AuditClient,
    #[inject]
    child: ChildClient,
    /// 仅测试临时目录中的输出路径
    #[input]
    pub path: String,
}
#[component_interface(
    namespace = "pty",
    name = "observer",
    version = 1,
    portable
)]
impl Observer {
    /// 消费者自身的可观测身份；不替换任何业务接口
    pub fn ready(&self) -> Result<bool> {
        Ok(true)
    }
}
fn record(path: &str, value: serde_json::Value) -> Result<()> {
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{value}")?;
        file.sync_all()
    };
    write()
        .map_err(|error| composition_compat::Error::Script(error.to_string()))
}
async fn observe(
    instance: Observer,
    context: CallContext,
) -> Result<CallEffect<Observer>> {
    let (text, number) = instance
        .echo
        .in_context(context.clone())
        .greet("PTY".into())
        .await?;
    let value = serde_json::json!({
        "event": "observed",
        "text": text,
        "number": number,
        "greeter_live": instance.greeter.in_context(context.clone())
            .live().await?,
        "greeter_initializing": instance.greeter.in_context(context.clone())
            .initializing().await?,
        "echo_live": instance.audit.in_context(context.clone()).live().await?,
        "echo_initialized": instance.audit.in_context(context.clone())
            .initialized().await?,
        "child": instance.child.in_context(context).label().await?,
    });
    record(&instance.path, value)?;
    let path = instance.path.clone();
    Ok(CallEffect::new(
        instance,
        Box::new(move |_| Box::pin(released(path))),
    ))
}

async fn released(path: String) -> Result<()> {
    record(&path, serde_json::json!({"event": "released"}))
}
