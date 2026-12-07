use composition_compat::portable::{CallContext, CallEffect};
use composition_compat::{Component, Result, component_interface};

struct Dependency;
#[component_interface(
    namespace = "late",
    name = "dependency",
    version = 1,
    portable
)]
impl Dependency {
    pub fn label(&self) -> Result<String> {
        unreachable!()
    }
}
struct Events;
#[component_interface(
    namespace = "late",
    name = "events",
    version = 1,
    portable
)]
impl Events {
    pub fn record(&self, _event: String) -> Result<()> {
        unreachable!()
    }
}
#[derive(Component)]
#[component(portable, initialize = initialize, input_name = "late.optional.inputs")]
struct Optional {
    #[inject]
    dependency: Option<DependencyClient>,
    #[inject]
    events: EventsClient,
}
async fn initialize(
    instance: Optional,
    context: CallContext,
) -> Result<CallEffect<Optional>> {
    let label = instance.label(context.clone()).await?;
    instance
        .events
        .in_context(context)
        .record(format!("start:{label}"))
        .await?;
    let events = instance.events.clone();
    Ok(CallEffect::new(
        instance,
        Box::new(move |context| {
            Box::pin(async move {
                events
                    .in_context(context)
                    .record(format!("stop:{label}"))
                    .await
            })
        }),
    ))
}
#[component_interface(
    namespace = "late",
    name = "optional",
    version = 1,
    portable
)]
impl Optional {
    pub async fn label(&self, context: CallContext) -> Result<String> {
        match &self.dependency {
            Some(client) => client.in_context(context).label().await,
            None => Ok("absent".into()),
        }
    }
}
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<Optional>()
}
composition_native::export_module!(module);
