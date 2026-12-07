// 此源码同时纳入Manager宿主测试及晚编译模块，业务和依赖只声明一次。
use composition_compat::{
    ExportObject, Result, Value, component_interface,
    portable::assembly::{PortableAssembly, PreparedComponent},
    portable::{CallContext, CallEffect, ServiceObject},
};
use std::{cell::Cell, rc::Rc};

/// Lua依赖与原生消费者共用的资源计数契约
pub struct Echo(Cell<i64>);
#[component_interface(
    namespace = "manager_native",
    name = "echo",
    version = 1,
    portable
)]
impl Echo {
    /// 返回固定前缀及原文
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(format!("echo:{text}"))
    }
    /// 记录一个活跃依赖实例
    pub fn enter(&self) -> Result<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
    /// 清理一个依赖实例
    pub fn leave(&self) -> Result<()> {
        self.0.set(self.0.get() - 1);
        Ok(())
    }
    /// 当前尚未回收的实例数
    pub fn live(&self) -> Result<i64> {
        Ok(self.0.get())
    }
}

/// 同一模块根及子服务的只读接口
pub struct Panel(String);
#[component_interface(
    namespace = "manager_native",
    name = "panel",
    version = 1,
    portable
)]
impl Panel {
    /// 返回激活时经真实依赖求得的文本
    pub fn get(&self) -> Result<String> {
        Ok(self.0.clone())
    }
}
impl PortableAssembly for Panel {
    type Inputs = String;
    fn prepare_portable(inputs: String) -> Result<PreparedComponent> {
        let children = if inputs.starts_with("child:") {
            Vec::new()
        } else {
            vec![Self::prepare_portable(format!("child:{inputs}"))?]
        };
        let mut dependencies = vec![Echo::contract().into()];
        if inputs.starts_with("child:") {
            dependencies.push(Panel::contract().into());
        }
        PreparedComponent::new(
            inputs.clone(),
            vec![panel_contract(&inputs)],
            dependencies,
            children,
            move |context, dependencies| {
                Box::pin(activate(context, dependencies, inputs.clone()))
            },
        )
    }
}
fn panel_contract(input: &str) -> composition_compat::Contract {
    let mut identity = Panel::interface_id();
    if input.starts_with("child:") {
        identity.name = "child".into();
    }
    Panel::contract_at(identity)
}
async fn activate(
    context: CallContext,
    dependencies: Vec<Option<ServiceObject>>,
    input: String,
) -> Result<CallEffect<Value>> {
    if input.starts_with("child:") {
        let parent = composition_compat::portable::assembly::dependency::<
            PanelClient,
        >(
            &dependencies, context.clone(), &Panel::contract()
        )?;
        assert!(parent.get().await?.starts_with("echo:"));
    }
    let echo = composition_compat::portable::assembly::dependency::<EchoClient>(
        &dependencies,
        context.clone(),
        &Echo::contract(),
    )?;
    let text = echo.echo(input.clone()).await?;
    echo.enter().await?;
    let value = if input == "fail" || input == "child:fail-child" {
        Err(composition_compat::Error::Script(
            "fixture initialization rejected".into(),
        ))
    } else {
        context
            .publish_at(Rc::new(Panel(text)), panel_contract(&input))
            .map(|object| Value::List(vec![object.into_value()]))
    };
    Ok(CallEffect {
        value,
        undo: Some(Box::new(move |cleanup| {
            Box::pin(async move {
                // 观察跨await清理，不能依赖替换提交后恰好立即完成旧回执。
                cleanup.sleep(5).await?;
                echo.in_context(cleanup).leave().await
            })
        })),
    })
}
