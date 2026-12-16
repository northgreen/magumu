//! 生命周期由产品入口统一管理，具体组件保留自己的调用域。
use std::future::Future;

use composition_host::Application;
use magumu_session_api::{Error, Result};

/// 装配成功后驱动入口，在返回前退役本次装配持有的组件。
/// 关闭失败时保留原运行错误；运行成功时返回关闭错误。
pub(super) async fn run<Entry, Output>(
    application: &Application,
    profile: &'static str,
    install: impl Future<Output = composition_compat::Result<Entry>>,
    drive: impl Future<Output = Result<Output>>,
    retire: impl AsyncFnOnce(Entry) -> composition_compat::Result<()>,
) -> Result<Output> {
    let entry = install.await.map_err(protocol)?;
    super::startup_timing::record_assembly(application, profile).await;
    let result = drive.await;
    let cleanup = retire(entry).await.map_err(protocol);
    if cleanup.is_ok() {
        super::startup_timing::record_assembly(
            application,
            &format!("{profile}-retired"),
        )
        .await;
        tracing::debug!(
            event = "app_product_entry_retired",
            profile,
            application_id = application.instance_id(),
            "产品入口已退役"
        );
    }
    result.and_then(|value| cleanup.map(|()| value))
}

fn protocol(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, future::ready};

    fn host_error() -> composition_compat::Error {
        composition_compat::Error::InvalidOperation("fixture failure".into())
    }

    #[tokio::test]
    async fn activation_failure_does_not_drive_or_retire() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                let result: Result<()> = run(
                    &app,
                    "test",
                    ready(Err::<(), _>(host_error())),
                    async { panic!("drive before activation") },
                    async |()| panic!("retire without activation"),
                )
                .await;
                assert!(matches!(result, Err(Error::Protocol(_))));
                app.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn retirement_runs_after_drive_and_preserves_the_primary_error() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                for succeeds in [false, true] {
                    let phase = Cell::new(0);
                    let result = run(
                        &app,
                        "test",
                        async {
                            phase.set(1);
                            Ok(())
                        },
                        async {
                            assert_eq!(phase.replace(2), 1);
                            if succeeds {
                                Ok(())
                            } else {
                                Err(Error::Cancelled)
                            }
                        },
                        async |()| {
                            assert_eq!(phase.replace(3), 2);
                            Err(host_error())
                        },
                    )
                    .await;
                    assert_eq!(phase.get(), 3);
                    if succeeds {
                        assert!(matches!(result, Err(Error::Protocol(_))));
                    } else {
                        assert!(matches!(result, Err(Error::Cancelled)));
                    }
                }
                app.shutdown().await.unwrap();
            })
            .await;
    }
}
