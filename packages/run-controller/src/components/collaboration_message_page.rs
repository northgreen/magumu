use crate::{Application, Error, Id, Result};
use composition_compat::component_interface;
use magumu_collaboration::select_message_page;

const INTERFACE: &str = "agent.collaboration_message_page/v1";

#[derive(composition_host::Component)]
struct CollaborationMessagePage {}

#[component_interface(
    namespace = "agent",
    name = "collaboration_message_page",
    version = 1
)]
impl CollaborationMessagePage {
    /// Select IDs from one authorized page window in acceptance order.
    pub fn select(
        &self,
        window: Vec<Id>,
        after: Option<Id>,
        limit: usize,
    ) -> composition_compat::Result<Vec<Id>> {
        if !(1..=200).contains(&limit)
            || window.len() > limit + usize::from(after.is_some())
            || after.is_some_and(|cursor| window.first() != Some(&cursor))
        {
            return Err(composition_compat::Error::InvalidOperation(
                "无效的群消息分页窗口".into(),
            ));
        }
        Ok(select_message_page(&window, after, limit).to_vec())
    }
}

pub(crate) async fn install(application: &Application) -> Result<()> {
    application
        .install::<CollaborationMessagePage>(CollaborationMessagePageInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}

pub(super) async fn select(
    application: &Application,
    window: Vec<Id>,
    after: Option<Id>,
    limit: usize,
) -> Result<Vec<Id>> {
    let scope = application
        .scope_root("group.message_page", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = select_in(scope.context(), window, after, limit).await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|selected| cleanup.map(|()| selected))
}

async fn select_in(
    context: composition_compat::GuestContext,
    window: Vec<Id>,
    after: Option<Id>,
    limit: usize,
) -> Result<Vec<Id>> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client =
        CollaborationMessagePageClient::new(object, context).map_err(bridge)?;
    client.select(window, after, limit).await.map_err(bridge)
}

pub(super) fn check_selection(
    selected: &[Id],
    messages: &[&magumu_collaboration::GroupMessage],
) -> Result<()> {
    if !selected.iter().copied().eq(messages.iter().map(|m| m.id)) {
        return Err(Error::Protocol(
            "群消息分页组件返回了不匹配的消息窗口".into(),
        ));
    }
    Ok(())
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("群消息分页组件：{error}"))
}

#[cfg(test)]
#[path = "../collaboration/message_page_tests.rs"]
mod tests;
