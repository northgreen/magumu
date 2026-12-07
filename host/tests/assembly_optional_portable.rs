//! portable槽位保留缺席位置，必需槽及已有对象继续核对。
use composition_compat::{
    ExportObject, InterfaceId, Result, component_interface,
    portable::{CallContext, ServiceObject, assembly::PortableAssembly},
};
use composition_host::{Application, Component};

#[derive(Component)]
#[component(portable)]
struct Source {
    #[input]
    value: String,
}
#[component_interface(
    namespace = "optional_portable",
    name = "source",
    version = 1,
    portable
)]
impl Source {
    pub fn read(&self) -> Result<String> {
        Ok(self.value.clone())
    }
}
fn absent_identity() -> InterfaceId {
    InterfaceId {
        namespace: "optional_portable".into(),
        name: "absent".into(),
        major: 1,
    }
}
#[derive(Component)]
#[component(portable)]
struct Consumer {
    #[inject(identity = absent_identity())]
    absent: Option<SourceClient>,
    #[inject]
    source: SourceClient,
}
#[component_interface(
    namespace = "optional_portable",
    name = "consumer",
    version = 1,
    portable
)]
impl Consumer {
    pub async fn read(&self, caller: CallContext) -> Result<String> {
        assert!(self.absent.is_none());
        self.source.in_context(caller).read().await
    }
}

#[tokio::test]
async fn absent_slot_preserves_the_following_required_slot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            app.install::<Source>(SourceInputs {
                value: "present".into(),
            })
            .await
            .unwrap();
            app.install::<Consumer>(ConsumerInputs {}).await.unwrap();
            let scope = app
                .scope_root(
                    "portable-observer",
                    vec![
                        Source::interface_id().key(),
                        Consumer::interface_id().key(),
                    ],
                )
                .await
                .unwrap();
            let client = ConsumerClient::new(
                scope
                    .require(&Consumer::interface_id().key())
                    .await
                    .unwrap(),
                scope.context(),
            )
            .unwrap();
            assert_eq!(client.read().await.unwrap(), "present");
            let prepared =
                Consumer::prepare_portable(ConsumerInputs {}).unwrap();
            let context = CallContext::local(
                scope.context(),
                scope.context(),
                app.executor(),
            );
            assert!(
                prepared
                    .activate(context.clone(), vec![None, None])
                    .await
                    .is_err()
            );
            let wrong = ServiceObject::from(
                scope
                    .require(&Consumer::interface_id().key())
                    .await
                    .unwrap(),
            );
            let source = ServiceObject::from(
                scope.require(&Source::interface_id().key()).await.unwrap(),
            );
            assert!(matches!(
                prepared
                    .activate(context, vec![Some(wrong), Some(source)])
                    .await,
                Err(composition_compat::Error::ContractMismatch(_))
            ));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
