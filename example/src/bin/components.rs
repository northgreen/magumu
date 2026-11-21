//! 用同一条实际调用链说明接口声明、对象创建、组件装配、依赖注入和类型化调用
use composition_compat::{ExportObject, GuestContext, Result, component_interface};
use composition_host::{Application, Component};

#[derive(Component)]
struct Echo {
    #[input]
    prefix: String,
}
#[component_interface(namespace = "demo", name = "echo", version = 1)]
impl Echo {
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(format!("{}{text}", self.prefix))
    }
}

#[derive(Component)]
struct Greeter {
    #[inject]
    echo: EchoClient,
    #[input]
    prefix: String,
}
#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    pub async fn greet(&self, caller: GuestContext, name: String) -> Result<String> {
        // 依赖能力来自装配，资源记账沿本次实际调用者，不能误用装配者的上下文
        self.echo
            .in_context(caller)
            .echo(format!("{}，{name}", self.prefix))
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

    // 接口宏不创建组件；install根据装配声明挂载工厂，再由core激活和发布
    let echo = application
        .install::<Echo>(EchoInputs {
            prefix: String::new(),
        })
        .await?;

    application
        .install::<Greeter>(GreeterInputs {
            prefix: "你好".into(),
        })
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
    // 依赖更换后core重建Greeter绑定；旧客户端仍绑原代次，不静默指向新实现
    echo.retire().await?;
    application
        .install::<Echo>(EchoInputs {
            prefix: "回声2:".into(),
        })
        .await?;
    application.runtime().settle().await?;
    assert!(greeter.greet("旧调用".into()).await.is_err());
    let caller = application
        .scope("replacement.caller", vec![Greeter::interface_id().key()])
        .await?;
    let object = caller.require(&Greeter::interface_id().key()).await?;
    let greeter = GreeterClient::new(object, caller.context())?;
    let reply = greeter.greet("世界".into()).await?;
    assert_eq!(reply, "回声2:你好，世界");
    println!("{reply}");
    caller.close().await?;
    application.shutdown().await?;
    assert_eq!(application.executor().live_endpoints(), 0);
    Ok(())
}
