//! Journal写入是独立受管服务；业务确认只能在checkpoint完成后发出
use crate::*;
use composition_compat::{Contract, ExportObject, component_interface};
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};
pub const INTERFACE: &str = "agent.journal/v1";
pub fn contract() -> Contract {
    JournalService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("Journal组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
struct JournalService {
    journal: Arc<Mutex<Journal>>,
}
#[component_interface(namespace = "agent", name = "journal", version = 1)]
impl JournalService {
    pub async fn append(&self, input: String) -> composition_compat::Result<String> {
        let snapshot: Snapshot = serde_json::from_str(&input).map_err(foreign)?;
        let journal = self.journal.clone();
        let result = tokio::task::spawn_blocking(move || {
            journal
                .lock()
                .map_err(|_| Error::Io("Journal写入锁损坏".into()))?
                .append(&snapshot)
        })
        .await
        .map_err(|error| Error::Io(error.to_string()))
        .and_then(|result| result);
        serde_json::to_string(&result).map_err(foreign)
    }
}
pub(crate) async fn install(application: &Application, journal: Journal) -> Result<JournalClient> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("Journal契约不匹配".into()));
        }
        return Ok(JournalClient {
            application: application.clone(),
            context: tokio::sync::watch::channel(None).0,
        });
    }
    let journal = Arc::new(Mutex::new(journal));
    application
        .provide(contract(), move |owner, executor| {
            let journal = journal.clone();
            Box::pin(async move { Rc::new(JournalService { journal }).export(&executor, owner) })
        })
        .await
        .map_err(bridge)?;
    Ok(JournalClient {
        application: application.clone(),
        context: tokio::sync::watch::channel(None).0,
    })
}
#[derive(Clone)]
pub(crate) struct JournalClient {
    application: Application,
    context: tokio::sync::watch::Sender<Option<composition_compat::GuestContext>>,
}
impl JournalClient {
    pub fn bind(&self, context: composition_compat::GuestContext) {
        self.context.send_replace(Some(context));
    }
    pub fn is_cleanup(&self) -> bool {
        self.context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.is_cleanup())
    }
    pub async fn append(&self, snapshot: &Snapshot) -> Result<()> {
        let mut changes = self.context.subscribe();
        while self.application.cancellation().is_cancelled() && !self.is_cleanup() {
            changes.changed().await.map_err(|_| Error::Interrupted)?;
        }
        let bound = self.context.borrow().clone();
        if let Some(context) = bound {
            return append_in(&context, snapshot).await;
        }
        let scope = self
            .application
            .scope("journal.checkpoint", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = append_in(&scope.context(), snapshot).await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and(cleanup)
    }
}
async fn append_in(context: &composition_compat::GuestContext, snapshot: &Snapshot) -> Result<()> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client = JournalServiceClient::new(object, context.clone()).map_err(bridge)?;
    let output = client
        .append(serde_json::to_string(snapshot)?)
        .await
        .map_err(bridge)?;
    serde_json::from_str::<Result<()>>(&output).map_err(Error::from)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_journal_matches_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "journal".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "append".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
