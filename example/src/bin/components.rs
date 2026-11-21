//! 用同一条实际调用链说明接口声明、对象创建、组件装配、依赖注入和类型化调用
use composition_compat::{ExportObject, GuestContext, Result, component_interface};
use composition_host::Application;
use std::rc::Rc;

struct Echo;
#[component_interface(namespace = "demo", name = "echo", version = 1)]
impl Echo {
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(text)
    }
}

struct Greeter {
    echo: EchoClient,
}
#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    pub async fn greet(&self, caller: GuestContext, name: String) -> Result<String> {
        // 依赖能力来自装配，资源记账沿本次实际调用者，不能误用装配者的上下文
        self.echo
            .in_context(caller)
            .echo(format!("你好，{name}"))
            .await
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new().run_until(run()).await
}

async fn run() -> Result<()> {
    let application = Application::new();
    application.start().await?;

    // 接口宏没有创建组件；provide才将工厂挂到应用根，由core激活和发布对象
    application
        .provide(Echo::contract(), |owner, executor| {
            Box::pin(async move { Rc::new(Echo).export(&executor, owner) })
        })
        .await?;

    application
        .provide_with(
            Greeter::contract(),
            vec![Echo::interface_id().key()],
            |owner, executor| {
                Box::pin(async move {
                    let echo = owner.require_object(&Echo::interface_id().key()).await?;
                    let echo = EchoClient::new(echo, owner.clone())?;
                    Rc::new(Greeter { echo }).export(&executor, owner)
                })
            },
        )
        .await?;

    let name = Greeter::interface_id().key();
    let caller = application
        .scope("example.caller", vec![name.clone()])
        .await?;
    let greeter = GreeterClient::new(caller.require(&name).await?, caller.context())?;
    let reply = greeter.greet("世界".into()).await?;
    assert_eq!(reply, "你好，世界");
    println!("{reply}");

    caller.close().await?;
    application.shutdown().await?;
    assert_eq!(application.executor().live_endpoints(), 0);
    Ok(())
}
