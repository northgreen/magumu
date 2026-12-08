//! 生成分派返回错误也必须登记逆操作；输出转换与业务失败都不能泄漏已取得资源
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

#[derive(Debug)]
struct Unencodable;
impl ComponentValue for Unencodable {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::String
    }
    fn into_value(self) -> Result<Value> {
        Err(Error::Script("output conversion rejected".into()))
    }
    fn from_value(_: Value) -> Result<Self> {
        Err(Error::Script("not an input type".into()))
    }
}
#[derive(Default)]
struct Resources {
    live: Cell<usize>,
    released: RefCell<Vec<&'static str>>,
}
impl Resources {
    fn acquire(self: &Rc<Self>, name: &'static str) -> LocalUndo {
        self.live.set(self.live.get() + 1);
        let resources = self.clone();
        Box::new(move |_| {
            Box::pin(async move {
                resources.live.set(resources.live.get() - 1);
                resources.released.borrow_mut().push(name);
                Ok(())
            })
        })
    }
}
struct ResourceService {
    resources: Rc<Resources>,
}
#[component_interface(namespace = "test", name = "effects", version = 1)]
impl ResourceService {
    pub fn broken_output(&self) -> Result<TypedEffect<Unencodable>> {
        Ok(TypedEffect::new(
            Unencodable,
            self.resources.acquire("output conversion"),
        ))
    }
    pub fn reported_error(&self) -> Result<TypedEffect<String>> {
        Ok(TypedEffect {
            value: Err(Error::Script("reported error".into())),
            undo: Some(self.resources.acquire("reported error")),
        })
    }
}
#[tokio::test]
async fn generated_dispatch_keeps_undo_for_conversion_and_reported_errors() {
    tokio::task::LocalSet::new()
        .run_until(check_failed_effects())
        .await;
}
async fn check_failed_effects() {
    let executor = LocalExecutor::new();
    let runtime = Runtime::new_local();
    let loader = Loader::new(executor.clone(), Interfaces::default());
    let resources = Rc::new(Resources::default());
    let saved = Rc::new(RefCell::new(None));
    let (slot, state, local) =
        (saved.clone(), resources.clone(), executor.clone());
    let definition = Definition {
        name: "effect-owner".into(),
        backend: "native".into(),
        source: String::new(),
        inject: vec![],
        provide: vec![],
    };
    let component = loader
        .native(definition, move |owner, _| {
            let (slot, resources, executor) =
                (slot.clone(), state.clone(), local.clone());
            Box::pin(async move {
                let object = Rc::new(ResourceService { resources })
                    .export(&executor, owner.clone())?;
                *slot.borrow_mut() = Some((owner, object));
                Ok(Effect::read(Value::Null))
            })
        })
        .unwrap();
    let owner = runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let (context, object) = saved.borrow_mut().take().unwrap();
    let client = ResourceServiceClient::new(object, context).unwrap();

    assert_eq!(
        client.broken_output().await.unwrap_err(),
        Error::Script("output conversion rejected".into())
    );
    assert_eq!(
        client.reported_error().await.unwrap_err(),
        Error::Script("reported error".into())
    );
    assert_eq!(
        resources.live.get(),
        2,
        "错误返回之前资源仍由调用者作用域持有"
    );
    assert!(resources.released.borrow().is_empty());

    runtime.request_dispose(owner).unwrap();
    runtime.settle().await.unwrap();
    assert_eq!(resources.live.get(), 0);
    assert_eq!(
        *resources.released.borrow(),
        vec!["reported error", "output conversion"]
    );
    assert!(
        client.reported_error().await.is_err(),
        "退役对象不能再获取资源"
    );
    runtime.shutdown().await.unwrap();
    executor.close().await.unwrap();
    assert_eq!(executor.live_endpoints(), 0);
}
