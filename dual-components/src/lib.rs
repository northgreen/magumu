//! 同一份业务、接口和依赖声明的内置／原生模块双部署组件
//!
//! [`Echo`] 依赖 [`Greeter`]，公开异步、回调、返回对象与资源回执；
//! [`Audit`] 与 Echo 共享状态，[`Child`] 是宿主管理的可选子图
//! [`EchoInputs`] 和 [`GreeterInputs`] 仅含可部署数据，准备工厂不初始化业务
//! 消费者统一使用生成的 [`EchoClient`]，部署选择只发生在装配入口
#![deny(missing_docs)]

mod deployment;
pub use deployment::{Deployment, DeploymentInputs};

use composition_compat::{
    Component, ComponentValue, Error, ExportObject, InterfaceId, Result, Value,
    component_interface,
    portable::{
        CallContext, CallEffect, Callback, ServiceObject, ServiceRef,
        assembly::{PortableAssembly, PreparedComponent},
    },
};
use std::{cell::Cell, future::Future, rc::Rc, task::Poll};

#[derive(Default)]
struct State {
    live: Cell<u64>,
    initialized: Cell<u64>,
    started: Cell<bool>,
}

/// 提供前缀回显和可逆资源的基础服务；内置及外置共用此声明
#[derive(Component)]
#[component(portable, input_name = "dual.greeter.inputs")]
pub struct Greeter {
    /// 回显前缀；不会在工厂准备阶段执行任何业务
    #[input]
    prefix: String,
    #[state]
    state: Rc<State>,
}
#[component_interface(
    namespace = "dual",
    name = "greeter",
    version = 1,
    portable
)]
impl Greeter {
    /// 回显完整整数和文本；保留 u64 精度
    pub fn echo(&self, text: String, number: u64) -> Result<(String, u64)> {
        Ok((format!("{}{text}", self.prefix), number))
    }
    /// 获取一份资源，逆操作随调用者作用域清理
    pub fn acquire(&self) -> Result<CallEffect<u64>> {
        let state = self.state.clone();
        state.live.set(state.live.get() + 1);
        Ok(CallEffect::new(
            state.live.get(),
            Box::new(move |_| {
                Box::pin(async move {
                    state.live.set(state.live.get() - 1);
                    Ok(())
                })
            }),
        ))
    }
    /// 当前尚未回收的资源数
    pub fn live(&self) -> Result<u64> {
        Ok(self.state.live.get())
    }
    /// 登记一次依赖组件初始化
    pub fn enter(&self) -> Result<()> {
        self.state.initialized.set(self.state.initialized.get() + 1);
        Ok(())
    }
    /// 撤销一次依赖组件初始化登记
    pub fn leave(&self) -> Result<()> {
        self.state.initialized.set(self.state.initialized.get() - 1);
        Ok(())
    }
    /// 当前依赖组件初始化登记数
    pub fn initializing(&self) -> Result<u64> {
        Ok(self.state.initialized.get())
    }
}
thread_local! {
    static EVALUATIONS: Cell<u64> = const { Cell::new(0) };
}
fn selected(name: &str) -> InterfaceId {
    EVALUATIONS.set(EVALUATIONS.get() + 1);
    InterfaceId {
        namespace: "dual".into(),
        name: name.into(),
        major: 1,
    }
}

/// 依赖 Greeter 的完整业务组件；多接口、子图和资源共用同一激活代次
#[derive(Component)]
#[component(portable, initialize = initialize, contracts = contracts(),
    exports = exports, children = children(&inputs)?,
    input_name = "dual.echo.inputs")]
pub struct Echo {
    #[inject(identity = selected(&inputs.greeter_name))]
    greeter: GreeterClient,
    #[inject(identity = Greeter::interface_id())]
    same_greeter: GreeterClient,
    /// 动态依赖的接口名，默认部署使用 greeter；身份只在 prepare 求值
    #[input]
    greeter_name: String,
    /// 传给 Greeter 前附加的文本后缀
    #[input]
    suffix: String,
    /// 用于验证失败初始化仍执行全部逆操作
    #[input]
    fail_initialize: bool,
    /// 用于验证清理失败保留 Faulted 与代码租约；正常部署设为 false
    #[input]
    fail_cleanup: bool,
    /// 是否装配宿主管理的 Child 子组件
    #[input]
    with_child: bool,
    #[state]
    state: Rc<State>,
}
async fn initialize(
    instance: Echo,
    context: CallContext,
) -> Result<CallEffect<Echo>> {
    instance
        .greeter
        .in_context(context.clone())
        .acquire()
        .await?;
    instance.greeter.in_context(context).enter().await?;
    let greeter = instance.greeter.clone();
    instance
        .state
        .initialized
        .set(instance.state.initialized.get() + 1);
    let value = if instance.fail_initialize {
        Err(Error::Script("initialization rejected".into()))
    } else {
        Ok(instance)
    };
    Ok(CallEffect {
        value,
        undo: Some(Box::new(move |cleanup| {
            Box::pin(async move { greeter.in_context(cleanup).leave().await })
        })),
    })
}
fn contracts() -> Vec<composition_compat::Contract> {
    vec![Echo::contract(), Audit::contract()]
}
fn exports(
    instance: Rc<Echo>,
    context: CallContext,
) -> Result<Vec<ServiceObject>> {
    Ok(vec![
        context.publish(instance.clone())?,
        context.publish(Rc::new(Audit { instance }))?,
    ])
}
fn children(inputs: &EchoInputs) -> Result<Vec<PreparedComponent>> {
    if !inputs.with_child {
        return Ok(Vec::new());
    }
    Ok(vec![Child::prepare_portable(ChildInputs {
        label: "host-owned".into(),
    })?])
}
#[component_interface(namespace = "dual", name = "echo", version = 1, portable)]
impl Echo {
    /// 同一调用上下文交错驱动两个依赖请求，不暴露底层 busy 状态
    pub async fn parallel(
        &self,
        context: CallContext,
    ) -> Result<(String, String)> {
        let left = self.greeter.in_context(context.clone());
        let right = self.greeter.in_context(context);
        pair(left.echo("left".into(), 1), right.echo("right".into(), 2)).await
    }
    /// 先发出 started 信号，再经宿主计时获取资源；用于取消和排空验证
    pub async fn delayed(
        &self,
        context: CallContext,
    ) -> Result<CallEffect<u64>> {
        self.state.started.set(true);
        context.sleep(30).await?;
        self.acquire()
    }
    /// 经注入依赖返回问候；整数固定为 u64::MAX，验证无 JSON 中转损失
    pub async fn greet(
        &self,
        context: CallContext,
        text: String,
    ) -> Result<(String, u64)> {
        let _ = (&self.greeter_name, &self.same_greeter, self.with_child);
        self.greeter
            .in_context(context)
            .echo(format!("{text}{}", self.suffix), u64::MAX)
            .await
    }
    /// 当前线程已执行的动态依赖身份求值数；重新激活不应再次求值
    pub fn evaluations(&self) -> Result<u64> {
        Ok(EVALUATIONS.get())
    }
    /// 等待宿主计时后调用宿主显式授予的回调
    pub async fn relay(
        &self,
        context: CallContext,
        callback: Callback,
        input: String,
    ) -> Result<String> {
        context.sleep(1).await?;
        callback.call(&context, input).await
    }
    /// 发布携带原代码租约的回调，回复 returned: 加输入文本
    pub fn callback(&self, context: CallContext) -> Result<Callback> {
        Callback::publish(&context, |_, input| {
            Box::pin(async move {
                let text = String::from_value(input)?;
                Ok(CallEffect::read(Value::String(format!("returned:{text}"))))
            })
        })
    }
    /// 返回完整 Counter 契约的对象，与 Audit 观察同一业务状态
    pub fn counter(&self, context: CallContext) -> Result<ServiceRef<Counter>> {
        ServiceRef::new(context.publish(Rc::new(Counter {
            state: self.state.clone(),
        }))?)
    }
    /// 获取一份可逆资源；关闭调用者后 live 必须归零
    pub fn acquire(&self) -> Result<CallEffect<u64>> {
        self.resource(1.0).map(|effect| effect.map(|_| Ok(1)))
    }
    /// 故意产生不可编码浮点数；转换失败仍必须保留资源逆操作
    pub fn bad_output(&self) -> Result<CallEffect<f64>> {
        self.resource(f64::NAN)
    }
    /// 返回正常协议传输的业务拒绝结果
    pub fn reject(&self) -> Result<std::result::Result<u64, String>> {
        Ok(Err("business rejection".into()))
    }
    /// 返回明确的 Script 错误；两种部署保留错误分类
    pub fn failure(&self) -> Result<String> {
        Err(Error::Script("explicit failure".into()))
    }
    /// 调用本模块刚发布的回调，验证自回调重入路径
    pub async fn own_callback(&self, context: CallContext) -> Result<String> {
        let callback = self.callback(context.clone())?;
        callback.call(&context, "self".to_string()).await
    }
}
async fn pair<A, B>(left: A, right: B) -> Result<(String, String)>
where
    A: Future<Output = Result<(String, u64)>>,
    B: Future<Output = Result<(String, u64)>>,
{
    let (mut left, mut right) = (Box::pin(left), Box::pin(right));
    let (mut a, mut b) = (None, None);
    std::future::poll_fn(|cx| {
        if a.is_none()
            && let Poll::Ready(value) = left.as_mut().poll(cx)
        {
            a = Some(value);
        }
        if b.is_none()
            && let Poll::Ready(value) = right.as_mut().poll(cx)
        {
            b = Some(value);
        }
        if a.is_none() || b.is_none() {
            return Poll::Pending;
        }
        let left = a.take().unwrap();
        let right = b.take().unwrap();
        Poll::Ready(left.and_then(|left| right.map(|right| (left.0, right.0))))
    })
    .await
}
impl Echo {
    fn resource(&self, output: f64) -> Result<CallEffect<f64>> {
        let state = self.state.clone();
        state.live.set(state.live.get() + 1);
        let fail_cleanup = self.fail_cleanup;
        Ok(CallEffect::new(
            output,
            Box::new(move |_| {
                Box::pin(async move {
                    if fail_cleanup {
                        return Err(Error::Script("cleanup rejected".into()));
                    }
                    state.live.set(state.live.get() - 1);
                    Ok(())
                })
            }),
        ))
    }
}

/// 与 Echo/Audit 共享状态的类型化返回对象
pub struct Counter {
    state: Rc<State>,
}
#[component_interface(
    namespace = "dual",
    name = "counter",
    version = 1,
    portable
)]
impl Counter {
    /// 当前 Echo 尚未回收的资源数
    pub fn live(&self) -> Result<u64> {
        Ok(self.state.live.get())
    }
}

/// Echo 的第二个公开接口；不创建第二份状态
pub struct Audit {
    instance: Rc<Echo>,
}
#[component_interface(
    namespace = "dual",
    name = "audit",
    version = 1,
    portable
)]
impl Audit {
    /// 异步调用是否已进入延迟阶段
    pub fn started(&self) -> Result<bool> {
        Ok(self.instance.state.started.get())
    }
    /// 当前 Echo 尚未回收的资源数
    pub fn live(&self) -> Result<u64> {
        Ok(self.instance.state.live.get())
    }
    /// 当前实例初始化次数；多接口共用一次初始化
    pub fn initialized(&self) -> Result<u64> {
        Ok(self.instance.state.initialized.get())
    }
}

/// 宿主管理所有权和激活代次的可选子组件
#[derive(Component)]
#[component(portable, input_name = "dual.child.inputs")]
pub struct Child {
    /// 子组件公开标签
    #[input]
    label: String,
}
#[component_interface(
    namespace = "dual",
    name = "child",
    version = 1,
    portable
)]
impl Child {
    /// 返回冻结输入中的标签
    pub fn label(&self) -> Result<String> {
        Ok(self.label.clone())
    }
}
