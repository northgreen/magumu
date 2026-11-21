//! 工厂只装配目录；注册校验和撤销责任分别实现，避免把生命周期藏在多层闭包里
use super::*;
#[derive(Clone, composition_host::Component)]
struct PresenterRegistry {
    #[input]
    app: Application,
    #[input]
    directory: Directory,
    #[input]
    state: Rc<RefCell<crate::Ui>>,
    #[input]
    changes: watch::Sender<u64>,
}
pub(super) fn contract() -> Contract {
    PresenterRegistry::contract()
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
    let registry = PresenterRegistry {
        app: app.clone(),
        directory: state.borrow().tool_presenters.clone(),
        state: state.clone(),
        changes,
    };
    bindings::ensure(app, root, &registry.directory, catalog(app).await?).await?;
    app.install_in::<PresenterRegistry>(
        root,
        PresenterRegistryInputs {
            app: registry.app,
            directory: registry.directory,
            state: registry.state,
            changes: registry.changes,
        },
    )
    .await
    .map_err(bridge)?;
    Ok(())
}
#[component_interface(namespace = "ui", name = "tool_presenters", version = 1)]
impl PresenterRegistry {
    pub async fn register(
        &self,
        caller: GuestContext,
        input: String,
        // v1把运行时工具身份放在Dynamic参数里；validate仍核对完整指纹及宿主签发源
        tool: Value,
        handler: ObjectRef<ToolPresenter>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        let registration: Registration = serde_json::from_str(&input).map_err(foreign)?;
        let Value::Object(tool) = tool else {
            return Err(foreign("注册展示器需要只读工具绑定能力"));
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
                handler: handler.object,
            },
        );
        changed(&self.state, &self.changes);
        let registry = self.clone();
        Ok(TypedEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    registry.remove(key, identity);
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
