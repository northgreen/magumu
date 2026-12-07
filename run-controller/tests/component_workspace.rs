use magumu_run_controller::*;
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
struct Exclusive {
    entered: mpsc::Sender<()>,
    release: CancellationToken,
    active: Rc<Cell<usize>>,
    maximum: Rc<Cell<usize>>,
}
impl Tool for Exclusive {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let (entered, release, active, maximum) = (
            self.entered.clone(),
            self.release.clone(),
            self.active.clone(),
            self.maximum.clone(),
        );
        Box::pin(async move {
            active.set(active.get() + 1);
            maximum.set(maximum.get().max(active.get()));
            entered.send(()).await.unwrap();
            release.cancelled().await;
            active.set(active.get() - 1);
            Ok(serde_json::json!({"done":true}))
        })
    }
}
fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: name.into(),
        description: "exclusive".into(),
        input: serde_json::json!({"type":"object"}),
        output: serde_json::json!({"type":"object"}),
        generation: 0,
        permission: Permission::Write,
        parallel: false,
    }
}
#[tokio::test]
async fn separate_tool_directories_share_one_canonical_workspace_lock_authority()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let first = Tools::in_application(application.clone());
            let second = Tools::in_application(application.clone());
            let (active, maximum) =
                (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
            let (entered, mut entries) = mpsc::channel(4);
            let release = CancellationToken::new();
            let _a = first
                .register(
                    spec("test.first"),
                    Exclusive {
                        entered: entered.clone(),
                        release: release.clone(),
                        active: active.clone(),
                        maximum: maximum.clone(),
                    },
                )
                .unwrap();
            let _b = second
                .register(
                    spec("test.second"),
                    Exclusive {
                        entered,
                        release: release.clone(),
                        active,
                        maximum: maximum.clone(),
                    },
                )
                .unwrap();
            let root = tempfile::tempdir().unwrap();
            let (progress, _rx) = mpsc::channel(4);
            let context = ToolContext {
                subject: magumu_run_controller::ExecutionSubject::Task(2),
                agent: 1,
                task: 2,
                run: 3,
                workspace: root.path().into(),
                cancel: CancellationToken::new(),
                progress,
            };
            let first_spec = first.snapshot().remove(0);
            let second_spec = second.snapshot().remove(0);
            let first_context = context.clone();
            let a = tokio::task::spawn_local(async move {
                first
                    .execute(&first_spec, first_context, serde_json::json!({}))
                    .await
            });
            entries.recv().await.unwrap();
            let mut second_context = context;
            second_context.workspace = root.path().join(".");
            let b = tokio::task::spawn_local(async move {
                second
                    .execute(
                        &second_spec,
                        second_context,
                        serde_json::json!({}),
                    )
                    .await
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(40), entries.recv())
                    .await
                    .is_err(),
                "第二个工具不应越过共享工作区锁"
            );
            release.cancel();
            a.await.unwrap().unwrap();
            b.await.unwrap().unwrap();
            assert_eq!(maximum.get(), 1);
            application.shutdown().await.unwrap();
        })
        .await;
}
