//! 工厂只装配目录；注册校验和撤销责任分别实现，避免把生命周期藏在多层闭包里
use super::*;
#[derive(Clone)]
struct Registry {
    app: Application,
    directory: Directory,
    state: Rc<RefCell<crate::Ui>>,
    changes: watch::Sender<u64>,
}
pub(in crate::components) async fn install(
    app: &Application,
    root: &GuestContext,
    state: Rc<RefCell<crate::Ui>>,
    changes: watch::Sender<u64>,
) -> Result<()> {
    app.interfaces()
        .declare_contract(presenter_contract())
        .map_err(bridge)?;
    let registry = Registry {
        app: app.clone(),
        directory: state.borrow().tool_presenters.clone(),
        state: state.clone(),
        changes,
    };
    bindings::ensure(app, root, &registry.directory, catalog(app).await?).await?;
    app.provide_in(root, contract(), vec![], move |owner, executor| {
        let registry = registry.clone();
        Box::pin(async move {
            Object::export(&executor, owner, contract(), move |caller, _, args| {
                Box::pin(registry.clone().register(caller, args))
            })
        })
    })
    .await
    .map_err(bridge)?;
    Ok(())
}
impl Registry {
    async fn register(
        self,
        caller: GuestContext,
        mut args: Vec<Value>,
    ) -> composition_compat::Result<Effect> {
        let Value::String(input) = args.remove(0) else {
            unreachable!()
        };
        let registration: Registration = serde_json::from_str(&input).map_err(foreign)?;
        let Value::Object(tool) = args.remove(0) else {
            return Err(foreign("注册展示器需要只读工具绑定能力"));
        };
        let Value::Object(handler) = args.remove(0) else {
            unreachable!()
        };
        let tool_owner = self.validate(&registration, &tool).await?;
        let key = (registration.tool, registration.generation);
        if self.directory.entries.borrow().len() >= 256
            || self.directory.entries.borrow().contains_key(&key)
        {
            return Err(foreign("工具展示器已注册或目录已满"));
        }
        let identity = caller.identity();
        self.directory.entries.borrow_mut().insert(
            key.clone(),
            Entry {
                owner: caller.core_owner(),
                tool: tool_owner,
                handler,
            },
        );
        changed(&self.state, &self.changes);
        Ok(Effect::new(
            Value::Null,
            Box::new(move |_| {
                Box::pin(async move {
                    self.remove(key, identity);
                    Ok(())
                })
            }),
        ))
    }
    async fn validate(
        &self,
        registration: &Registration,
        tool: &Object,
    ) -> composition_compat::Result<composition_core::BindingId> {
        let spec = catalog(&self.app)
            .await
            .map_err(foreign)?
            .into_iter()
            .find(|spec| {
                spec.name == registration.tool && spec.generation == registration.generation
            })
            .ok_or_else(|| foreign("工具或代次不存在"))?;
        let expected = bindings::contract(&spec);
        let _binding = tool.pin_live_owner().await?;
        let provider = self
            .app
            .provider(&expected.interface.key())
            .await?
            .ok_or_else(|| foreign("只读工具绑定已退役"))?;
        if tool.fingerprint() != expected.fingerprint()?
            || !tool.originates_from(&self.app.runtime(), provider)
        {
            return Err(foreign("工具绑定不属于当前宿主签发提供者"));
        }
        self.app
            .provider(
                &next_agent::components::tool::contract(&spec)
                    .interface
                    .key(),
            )
            .await?
            .ok_or_else(|| foreign("原工具提供者不可用"))
    }
    fn remove(&self, key: (String, u64), identity: composition_core::BindingId) {
        let remove = self
            .directory
            .entries
            .borrow()
            .get(&key)
            .is_some_and(|entry| entry.owner.identity() == identity);
        if remove {
            self.directory.entries.borrow_mut().remove(&key);
            changed(&self.state, &self.changes);
        }
    }
}
