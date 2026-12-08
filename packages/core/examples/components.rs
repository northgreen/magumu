//! 对照两种装配方式：手动 provide/provide_with 与声明式 Component/install。
//!
//! 两种方式共用 Echo、Greeter 的接口和实现，各自在独立 Application 中运行。
//! 差别只在装配：手动方式显式声明并解析依赖，声明式方式由 inject 生成。
//! 运行 cargo run -p core --example components；无网络、配置文件或用户数据。
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, Result,
    component_interface,
};
use composition_host::{Application, Component, Service};
use std::rc::Rc;

// 第一部分：定义“提供什么方法”。接口宏不安装组件，也不执行业务。
// derive(Component) 额外生成装配声明；手动方式不会使用它生成的工厂。

/// 回声实现；input 是创建实例时传入的值，不是另一项服务。
#[derive(Component)]
struct Echo {
    #[input]
    prefix: String,
}

#[component_interface(namespace = "demo", name = "echo", version = 1)]
impl Echo {
    /// 本地实现没有 I/O，返回装配前缀与传入文字的拼接。
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(format!("{}{text}", self.prefix))
    }
}

/// 问候实现；echo 是接口依赖，prefix 是普通装配输入。
#[derive(Component)]
struct Greeter {
    #[inject]
    echo: EchoClient,
    #[input]
    prefix: String,
}

#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    /// 使用实际 caller 调用依赖，不把调用资源记在装配者名下。
    pub async fn greet(
        &self,
        caller: GuestContext,
        name: String,
    ) -> Result<String> {
        self.echo
            .in_context(caller)
            .echo(format!("{}，{name}", self.prefix))
            .await
    }
}

// 第二部分：手动装配。依赖声明、解析、构造均显式写出，便于对照自动版本。

async fn run_manual() -> Result<()> {
    println!("\n=== 方式一：手动 provide / provide_with ===");
    let application = Application::new();
    application.start().await?;

    // Echo 无依赖；工厂在每次激活时创建实现并导出对象。
    let echo = install_echo_manually(&application, String::new()).await?;

    // “提供什么、依赖什么、怎样创建”分别交给 provide_with。
    application
        .provide_with(
            Greeter::contract(),
            vec![Echo::interface_id().key()],
            |owner, executor| {
                Box::pin(create_greeter_manually(
                    owner,
                    executor,
                    "你好".into(),
                ))
            },
        )
        .await?;

    let original = call_greeter(&application, "你好，世界").await?;

    // Greeter 不拥有 Echo；退役提供者后由 core 重建依赖它的组件。
    echo.retire().await?;
    install_echo_manually(&application, "回声2:".into()).await?;
    application.runtime().settle().await?;
    verify_old_object_is_stale(&application, original).await?;
    call_greeter(&application, "回声2:你好，世界").await?;

    close_application(&application).await
}

async fn install_echo_manually(
    application: &Application,
    prefix: String,
) -> Result<Service> {
    application
        .provide(Echo::contract(), move |owner, executor| {
            Box::pin(create_echo_manually(owner, executor, prefix.clone()))
        })
        .await
}

async fn create_echo_manually(
    owner: GuestContext,
    executor: LocalExecutor,
    prefix: String,
) -> Result<Object> {
    Rc::new(Echo { prefix }).export(&executor, owner)
}

async fn create_greeter_manually(
    owner: GuestContext,
    executor: LocalExecutor,
    prefix: String,
) -> Result<Object> {
    // 依赖已在 provide_with 声明；工厂仍须显式取得对象、核对契约并注入。
    let object = owner.require_object(&Echo::interface_id().key()).await?;
    let echo = EchoClient::new(object, owner.clone())?;
    Rc::new(Greeter { echo, prefix }).export(&executor, owner)
}

// 第三部分：声明式装配。同样的依赖图，不再重复写依赖数组和解析代码。

async fn run_declarative() -> Result<()> {
    println!("\n=== 方式二：Component / inject / install ===");
    let application = Application::new();
    application.start().await?;

    let echo = application
        .install::<Echo>(EchoInputs {
            prefix: String::new(),
        })
        .await?;

    // inject 同时生成依赖声明、对象解析、客户端构造和字段注入。
    // GreeterInputs 只有 prefix；echo 由内核解析，不能伪装成普通输入传入。
    application
        .install::<Greeter>(GreeterInputs {
            prefix: "你好".into(),
        })
        .await?;

    let original = call_greeter(&application, "你好，世界").await?;

    echo.retire().await?;
    application
        .install::<Echo>(EchoInputs {
            prefix: "回声2:".into(),
        })
        .await?;
    application.runtime().settle().await?;
    verify_old_object_is_stale(&application, original).await?;
    call_greeter(&application, "回声2:你好，世界").await?;

    close_application(&application).await
}

// 第四部分：两种方式使用相同客户端、代次检查和清理机制。

async fn call_greeter(
    application: &Application,
    expected: &str,
) -> Result<Object> {
    // 调用方只被授予 Greeter，不直接取得 Echo 实现或修改其状态。
    let name = Greeter::interface_id().key();
    let caller = application
        .scope("example.caller", vec![name.clone()])
        .await?;
    let object = caller.require(&name).await?;
    let greeter = GreeterClient::new(object.clone(), caller.context())?;

    let reply = greeter.greet("世界".into()).await?;
    assert_eq!(reply, expected);
    println!("greet(世界) → {reply}");

    caller.close().await?;
    Ok(object)
}

async fn verify_old_object_is_stale(
    application: &Application,
    original: Object,
) -> Result<()> {
    let name = Greeter::interface_id().key();
    let caller = application
        .scope("example.stale-check", vec![name.clone()])
        .await?;
    let current = caller.require(&name).await?;
    assert_ne!(original.owner_identity(), current.owner_identity());

    // 使用仍然活跃的新 caller 检查旧对象，避免把“旧 Scope 已关闭”误当换代验证。
    let old_client = GreeterClient::new(original, caller.context())?;
    let error = old_client.greet("旧调用".into()).await.unwrap_err();
    assert!(matches!(
        error,
        composition_compat::Error::Core(
            composition_core::Error::StaleActivation
        )
    ));
    println!("提供者已替换：旧 Greeter 对象拒绝调用，新绑定可正常使用");
    caller.close().await
}

async fn close_application(application: &Application) -> Result<()> {
    application.shutdown().await?;
    assert_eq!(application.executor().live_endpoints(), 0);
    println!("应用已关闭，执行器端点归零");
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new()
        .run_until(async {
            run_manual().await?;
            run_declarative().await
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manual_assembly_calls_rebinds_and_releases_resources() {
        tokio::task::LocalSet::new()
            .run_until(run_manual())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn declarative_assembly_calls_rebinds_and_releases_resources() {
        tokio::task::LocalSet::new()
            .run_until(run_declarative())
            .await
            .unwrap();
    }
}
