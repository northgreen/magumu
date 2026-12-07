//! 真实激活验证注入名称不污染宏控制变量。
use composition_compat::LocalExecutor;
use composition_compat::portable::assembly::PortableAssembly;
use composition_compat::portable::assembly::PreparedComponent;
use composition_compat::portable::{CallContext, CallEffect};
use composition_compat::portable::{Callback, ServiceObject, ServiceRef};
use composition_compat::{Component, Definition, Effect, Interfaces, Loader};
use composition_compat::{ComponentValue, PortableValue};
use composition_compat::{Result, Value, component_interface};
use composition_core::{Runtime, View};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

thread_local! {
    static IDENTITIES: Cell<u32> = const { Cell::new(0) };
}
fn dependency_identity() -> composition_compat::InterfaceId {
    IDENTITIES.with(|count| count.set(count.get() + 1));
    <Echo as composition_compat::ExportObject>::interface_id()
}
struct Echo;
#[component_interface(namespace = "h", name = "echo", version = 1, portable)]
impl Echo {
    pub fn echo(&self, value: String) -> Result<String> {
        Ok(value)
    }
}

type PortableCallback = Callback;
type PortableService = ServiceRef<Echo>;
#[derive(ComponentValue, PortableValue)]
struct Caps {
    callbacks: Vec<Option<PortableCallback>>,
    service: PortableService,
}
struct Relay;
#[component_interface(namespace = "h", name = "relay", version = 1, portable)]
impl Relay {
    pub async fn relay(&self, ctx: CallContext, value: Caps) -> Result<Caps> {
        let object = value.service.object.clone();
        let client = EchoClient::new(object, ctx.clone())?;
        let text = client.echo("request".into()).await?;
        let callback = value.callbacks[0].as_ref().unwrap();
        let output: String = callback.call(&ctx, text).await?;
        assert_eq!(output, "host:request");
        Ok(value)
    }
}

#[derive(Component)]
#[component(portable, initialize = Self::initialize)]
struct First {
    #[inject(identity = dependency_identity())]
    context: EchoClient,
    #[inject]
    inputs: EchoClient,
    #[inject]
    dependencies: EchoClient,
    #[inject]
    provided: EchoClient,
    #[input]
    text: String,
    #[state(create = Self::create_state)]
    count: Cell<u32>,
}
impl First {
    fn create_state(inputs: &FirstInputs) -> Result<Cell<u32>> {
        Ok(Cell::new(inputs.text.len() as u32))
    }

    async fn initialize(
        value: Self,
        _: CallContext,
    ) -> Result<CallEffect<Self>> {
        value.count.set(value.count.get() + 1);
        Ok(CallEffect::read(value))
    }
}
#[component_interface(namespace = "h", name = "first", version = 1, portable)]
impl First {
    pub async fn check(&self) -> Result<String> {
        let mut text = self.context.echo(self.text.clone()).await?;
        text = self.inputs.echo(text).await?;
        text = self.dependencies.echo(text).await?;
        text = self.provided.echo(text).await?;
        Ok(format!("{text}:{}", self.count.get()))
    }
}

#[derive(Component)]
#[component(portable, initialize = init_b)]
struct Second {
    #[inject]
    provided: EchoClient,
    #[inject]
    dependencies: EchoClient,
    #[inject]
    inputs: EchoClient,
    #[inject(identity = dependency_identity())]
    context: EchoClient,
    #[input]
    text: String,
    #[state(create = create_second)]
    count: Cell<u32>,
}
fn create_second(inputs: &SecondInputs) -> Result<Cell<u32>> {
    Ok(Cell::new(inputs.text.len() as u32))
}
async fn init_b(value: Second, _: CallContext) -> Result<CallEffect<Second>> {
    value.count.set(value.count.get() + 1);
    Ok(CallEffect::read(value))
}
#[component_interface(namespace = "h", name = "second", version = 1, portable)]
impl Second {
    pub async fn check(&self) -> Result<String> {
        let mut text = self.context.echo(self.text.clone()).await?;
        text = self.inputs.echo(text).await?;
        text = self.dependencies.echo(text).await?;
        text = self.provided.echo(text).await?;
        Ok(format!("{text}:{}", self.count.get()))
    }
}

#[tokio::test]
async fn inject_names_and_orders_activate_twice_with_frozen_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            IDENTITIES.with(|count| count.set(0));
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let context = context(&runtime, &executor).await;
            let dependency = context.publish(Rc::new(Echo)).unwrap();
            roundtrip(&context, dependency.clone()).await;
            let inputs = FirstInputs { text: "abc".into() };
            let first = First::prepare_portable(inputs).unwrap();
            let inputs = SecondInputs { text: "abc".into() };
            let second = Second::prepare_portable(inputs).unwrap();
            assert_eq!(IDENTITIES.with(Cell::get), 2);
            for _ in 0..2 {
                let object = activate(&first, &context, &dependency).await;
                assert_eq!(
                    FirstClient::new(object, context.clone())
                        .unwrap()
                        .check()
                        .await
                        .unwrap(),
                    "abc:4"
                );
                let object = activate(&second, &context, &dependency).await;
                assert_eq!(
                    SecondClient::new(object, context.clone())
                        .unwrap()
                        .check()
                        .await
                        .unwrap(),
                    "abc:4"
                );
            }
            assert_eq!(IDENTITIES.with(Cell::get), 2);
            drop((context, dependency, first, second));
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}

async fn context(runtime: &Runtime, executor: &LocalExecutor) -> CallContext {
    let loader = Loader::new(executor.clone(), Interfaces::default());
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let ex = executor.clone();
    let component = loader
        .native(
            Definition {
                name: "hygiene".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            move |owner, _| {
                let caller = owner.clone();
                let context = CallContext::local(caller, owner, ex.clone());
                *slot.borrow_mut() = Some(context);
                Box::pin(async { Ok(Effect::read(Value::Null)) })
            },
        )
        .unwrap();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    saved.borrow_mut().take().unwrap()
}

async fn roundtrip(context: &CallContext, dependency: ServiceObject) {
    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    let callback = Callback::publish(context, move |_, input| {
        observed.set(observed.get() + 1);
        Box::pin(async move {
            let input = String::from_value(input)?;
            Ok(CallEffect::read(format!("host:{input}").into_value()?))
        })
    })
    .unwrap();
    let relay = context.publish(Rc::new(Relay)).unwrap();
    let relay = RelayClient::new(relay, context.clone()).unwrap();
    let returned = relay
        .relay(Caps {
            callbacks: vec![Some(callback)],
            service: ServiceRef::new(dependency).unwrap(),
        })
        .await
        .unwrap();
    let output: String = returned.callbacks[0]
        .as_ref()
        .unwrap()
        .call(context, "returned".to_owned())
        .await
        .unwrap();
    assert_eq!(output, "host:returned");
    assert_eq!(calls.get(), 2);
}

async fn activate(
    prepared: &PreparedComponent,
    context: &CallContext,
    dependency: &ServiceObject,
) -> ServiceObject {
    let effect = prepared
        .activate(context.clone(), vec![Some(dependency.clone())])
        .await
        .unwrap();
    assert!(effect.undo.is_none());
    let Value::List(mut objects) = effect.value.unwrap() else {
        panic!("exports")
    };
    assert_eq!(objects.len(), 1);
    ServiceObject::from_value(objects.remove(0)).unwrap()
}
