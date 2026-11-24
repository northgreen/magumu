// 同一源码直接纳入固定宿主测试和晚编译模块，不定义第二份业务实现
use composition_compat::{
    Component, ComponentValue, Error, ExportObject, InterfaceId, Result, Value,
    component_interface,
    portable::{
        CallContext, CallEffect, Callback, ServiceObject, ServiceRef,
        assembly::{PortableAssembly, PreparedComponent},
    },
};
use std::{cell::Cell, rc::Rc};
use std::{future::Future, task::Poll};

#[derive(Default)]
struct State {
    live: Cell<u64>,
    initialized: Cell<u64>,
    started: Cell<bool>,
}
#[derive(Component)]
#[component(portable, input_name = "dual.echo.inputs")]
pub struct Echo {
    #[input]
    prefix: String,
    #[state]
    state: Rc<State>,
}
#[component_interface(namespace = "dual", name = "echo", version = 1, portable)]
impl Echo {
    /// 回显完整整数和文本，不经过JSON
    pub fn echo(&self, text: String, number: u64) -> Result<(String, u64)> {
        Ok((format!("{}{text}", self.prefix), number))
    }
    /// 初始化通过依赖获取真实受管资源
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
    pub fn live(&self) -> Result<u64> {
        Ok(self.state.live.get())
    }
    pub fn enter(&self) -> Result<()> {
        self.state.initialized.set(self.state.initialized.get() + 1);
        Ok(())
    }
    pub fn leave(&self) -> Result<()> {
        self.state.initialized.set(self.state.initialized.get() - 1);
        Ok(())
    }
    pub fn initializing(&self) -> Result<u64> {
        Ok(self.state.initialized.get())
    }
}
thread_local! { static EVALUATIONS: Cell<u64> = const { Cell::new(0) }; }
fn selected(name: &str) -> InterfaceId {
    EVALUATIONS.set(EVALUATIONS.get() + 1);
    InterfaceId {
        namespace: "dual".into(),
        name: name.into(),
        major: 1,
    }
}
#[derive(Component)]
#[component(portable, initialize = initialize, contracts = contracts(), exports = exports,
    children = children(&inputs)?, input_name = "dual.greeter.inputs")]
pub struct Greeter {
    #[inject(identity = selected(&inputs.echo_name))]
    echo: EchoClient,
    #[inject(identity = Echo::interface_id())]
    same_echo: EchoClient,
    #[input]
    echo_name: String,
    #[input]
    suffix: String,
    #[input]
    fail_initialize: bool,
    #[input]
    fail_cleanup: bool,
    #[input]
    with_child: bool,
    #[state]
    state: Rc<State>,
}
async fn initialize(instance: Greeter, context: CallContext) -> Result<CallEffect<Greeter>> {
    instance.echo.in_context(context.clone()).acquire().await?;
    instance.echo.in_context(context).enter().await?;
    let echo = instance.echo.clone();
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
            Box::pin(async move { echo.in_context(cleanup).leave().await })
        })),
    })
}
fn contracts() -> Vec<composition_compat::Contract> {
    vec![Greeter::contract(), Audit::contract()]
}
fn exports(instance: Rc<Greeter>, context: CallContext) -> Result<Vec<ServiceObject>> {
    Ok(vec![
        context.publish(instance.clone())?,
        context.publish(Rc::new(Audit { instance }))?,
    ])
}
fn children(inputs: &GreeterInputs) -> Result<Vec<PreparedComponent>> {
    if !inputs.with_child {
        return Ok(Vec::new());
    }
    Ok(vec![Child::prepare_portable(ChildInputs {
        label: "host-owned".into(),
    })?])
}
#[component_interface(namespace = "dual", name = "greeter", version = 1, portable)]
impl Greeter {
    pub async fn parallel(&self, context: CallContext) -> Result<(String, String)> {
        let left = self.echo.in_context(context.clone());
        let right = self.echo.in_context(context);
        pair(left.echo("left".into(), 1), right.echo("right".into(), 2)).await
    }
    pub async fn delayed(&self, context: CallContext) -> Result<CallEffect<u64>> {
        self.state.started.set(true);
        context.sleep(30).await?;
        self.acquire()
    }
    /// 同一依赖声明与同一客户端在两种部署中调用
    pub async fn greet(&self, context: CallContext, text: String) -> Result<(String, u64)> {
        let _ = (&self.echo_name, &self.same_echo, self.with_child);
        self.echo
            .in_context(context)
            .echo(format!("{text}{}", self.suffix), u64::MAX)
            .await
    }
    pub fn evaluations(&self) -> Result<u64> {
        Ok(EVALUATIONS.get())
    }
    pub async fn relay(
        &self,
        context: CallContext,
        callback: Callback,
        input: String,
    ) -> Result<String> {
        context.sleep(1).await?;
        callback.call(&context, input).await
    }
    pub fn callback(&self, context: CallContext) -> Result<Callback> {
        Callback::publish(&context, |_, input| {
            Box::pin(async move {
                let text = String::from_value(input)?;
                Ok(CallEffect::read(Value::String(format!("returned:{text}"))))
            })
        })
    }
    pub fn counter(&self, context: CallContext) -> Result<ServiceRef<Counter>> {
        ServiceRef::new(context.publish(Rc::new(Counter {
            state: self.state.clone(),
        }))?)
    }
    pub fn acquire(&self) -> Result<CallEffect<u64>> {
        self.resource(1.0).map(|e| e.map(|_| Ok(1)))
    }
    pub fn bad_output(&self) -> Result<CallEffect<f64>> {
        self.resource(f64::NAN)
    }
    pub fn reject(&self) -> Result<std::result::Result<u64, String>> {
        Ok(Err("business rejection".into()))
    }
    pub fn failure(&self) -> Result<String> {
        Err(Error::Script("explicit failure".into()))
    }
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
impl Greeter {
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
pub struct Counter {
    state: Rc<State>,
}
#[component_interface(namespace = "dual", name = "counter", version = 1, portable)]
impl Counter {
    pub fn live(&self) -> Result<u64> {
        Ok(self.state.live.get())
    }
}
pub struct Audit {
    instance: Rc<Greeter>,
}
#[component_interface(namespace = "dual", name = "audit", version = 1, portable)]
impl Audit {
    pub fn started(&self) -> Result<bool> {
        Ok(self.instance.state.started.get())
    }
    pub fn live(&self) -> Result<u64> {
        Ok(self.instance.state.live.get())
    }
    pub fn initialized(&self) -> Result<u64> {
        Ok(self.instance.state.initialized.get())
    }
}
#[derive(Component)]
#[component(portable, input_name = "dual.child.inputs")]
pub struct Child {
    #[input]
    label: String,
}
#[component_interface(namespace = "dual", name = "child", version = 1, portable)]
impl Child {
    pub fn label(&self) -> Result<String> {
        Ok(self.label.clone())
    }
}
