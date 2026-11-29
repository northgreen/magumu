//! 宿主唯一组件图拥有 pump 调用；先停止传输，再释放动态库依赖。
use composition_compat::{Effect, GuestContext, LocalExecutor, Value, component_interface};
use magumu_mcp_protocol::service::{ManagementClient, Request};
use std::{cell::RefCell, rc::Rc};
type Task = tokio::task::JoinHandle<composition_compat::Result<magumu_agent::Result<magumu_mcp_protocol::service::Response>>>;

#[derive(composition_host::Component)]
#[component(initialize = initialize)]
pub(super) struct Pumps {
    #[inject]
    mcp: ManagementClient,
}
#[component_interface(namespace = "app", name = "mcp_lifetime", version = 1)]
impl Pumps {
    /// 仅表示原组件图内的生命周期守卫已安装。
    pub fn ready(&self) -> composition_compat::Result<()> { Ok(()) }
}
async fn initialize(instance: Pumps, owner: GuestContext, executor: LocalExecutor)
    -> composition_compat::Result<Pumps> {
    let tasks = Rc::new(RefCell::new(Vec::<Task>::new()));
    let cleanup_tasks = tasks.clone();
    let client = instance.mcp.clone();
    let cleanup = executor.endpoint(move |context, _| {
        let client = client.in_context(context.clone());
        let tasks = cleanup_tasks.clone();
        Box::pin(async move {
            Ok(Effect::new(Value::Null, Box::new(move |context| {
                Box::pin(async move {
                    client.in_context(context).request(Request::Stop).await?
                        .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
                    let tasks = std::mem::take(&mut *tasks.borrow_mut());
                    for task in tasks {
                        task.await.map_err(|error| composition_compat::Error::Script(error.to_string()))??
                            .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
                    }
                    Ok(())
                })
            })))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    for request in [Request::AuditPump, Request::Pump] {
        let client = instance.mcp.in_context(owner.clone());
        tasks.borrow_mut().push(tokio::task::spawn_local(async move {
            client.request(request).await
        }));
    }
    Ok(instance)
}
