mod common;
use common::*;
use composition_compat::ExportObject;
use composition_host::Application;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;

struct LocalModel(Rc<Cell<u32>>);
impl MaintenanceModel for LocalModel {
    fn generate(
        &self,
        request: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            assert!(request.tool_allowlist.is_empty());
            assert_eq!(request.model, "control-script");
            self.0.set(self.0.get() + 1);
            Ok(JobReply {
                actions: Vec::new(),
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                },
            })
        })
    }
}
#[tokio::test]
async fn maintenance_control_is_separate_typed_capability_and_does_not_autostart()
 {
    tokio::task::LocalSet::new()
        .run_until(control_roundtrip())
        .await;
}
async fn control_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let calls = Rc::new(Cell::new(0));
    let runner = Rc::new(
        MaintenanceRunner::new(
            store,
            "reader".into(),
            "control-holder".into(),
            Rc::new(LocalModel(calls.clone())),
            None,
            Rc::new(TestClock(Cell::new(100))),
            MaintenanceConfig {
                model: "control-script".into(),
                ..MaintenanceConfig::default()
            },
        )
        .unwrap(),
    );
    let app = Application::new();
    app.start().await.unwrap();
    let component = app
        .install::<MaintenanceControl>(MaintenanceControlInputs { runner })
        .await
        .unwrap();
    let interface = MaintenanceControl::interface_id().key();
    let scope = app
        .scope_root("maintenance-controller", vec![interface.clone()])
        .await
        .unwrap();
    let client = MaintenanceControlClient::new(
        scope.require(&interface).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    assert!(!client.enabled().await.unwrap());
    assert_eq!(calls.get(), 0);
    assert!(matches!(
        client.run_job(JobKind::Verify, None).await.unwrap(),
        Err(Error::Disabled)
    ));
    client.set_enabled(true).await.unwrap();
    let publication = client
        .run_job(JobKind::Verify, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(publication.usage.input_tokens, 1);
    assert_eq!(calls.get(), 1);
    client.set_enabled(false).await.unwrap();
    assert!(matches!(
        client.run_job(JobKind::Verify, None).await.unwrap(),
        Err(Error::Disabled)
    ));
    component.retire().await.unwrap();
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
