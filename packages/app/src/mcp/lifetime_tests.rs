//! 组合根先关闭双 pump，再冻结 MCP 依赖；长调用禁止拖到 core undo 阶段。
use super::*;
use composition_compat::{ExportObject, component_interface};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;
#[derive(Default)]
struct State {
    stop: CancellationToken,
    entered: std::cell::Cell<usize>,
    finished: std::cell::Cell<usize>,
}
#[derive(composition_host::Component)]
struct Fake {
    #[input]
    state: Rc<State>,
}
#[component_interface(namespace = "app", name = "mcp", version = 2)]
impl Fake {
    pub async fn request(
        &self,
        request: Request,
    ) -> composition_compat::Result<magumu_run_controller::Result<Response>>
    {
        match request {
            Request::Pump | Request::AuditPump => {
                self.state.entered.set(self.state.entered.get() + 1);
                self.state.stop.cancelled().await;
                self.state.finished.set(self.state.finished.get() + 1);
            }
            Request::Stop => self.state.stop.cancel(),
            _ => {}
        }
        Ok(Ok(Response::Done))
    }
}
#[tokio::test]
async fn root_joins_both_pumps_before_application_shutdown() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let state = Rc::new(State::default());
            assert_eq!(Fake::contract(), Management::contract());
            app.install::<Fake>(FakeInputs {
                state: state.clone(),
            })
            .await
            .unwrap();
            let pumps = Pumps::open(&app).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while state.entered.get() != 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            pumps.close().await.unwrap();
            assert_eq!(state.finished.get(), 2);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
