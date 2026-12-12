//! 显式启用的生产 Run、背压与取消业务采样。
#[path = "performance_runtime/concurrency.rs"]
mod concurrency;
#[path = "performance_runtime/fixture.rs"]
mod fixture;
#[path = "performance_runtime/observe.rs"]
mod observe;
#[path = "performance_runtime/producer.rs"]
mod producer;
#[path = "performance_runtime/report.rs"]
mod report;
#[path = "performance_runtime/runtime.rs"]
mod runtime;
#[path = "performance_runtime/verify.rs"]
mod verify;

use report::{BenchResult, Report, Settings};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn distinct_workspaces_allow_overlapping_tool_batches() -> BenchResult<()>
{
    tokio::task::LocalSet::new()
        .run_until(async {
            for agents in [2, 8] {
                for parallel in [false, true] {
                    for cancelled in [false, true] {
                        let prefix = format!(
                            "fixture.a{agents}.parallel={parallel}.cancelled={cancelled}"
                        );
                        eprintln!("{prefix}: starting isolated tool batch");
                        let batch = tokio::time::timeout(
                            Duration::from_secs(120),
                            runtime::collect_batch(
                                agents, parallel, cancelled, &prefix,
                                &mut Report::default(),
                            ),
                        )
                        .await;
                        match batch {
                            Ok(result) => result?,
                            Err(_) => panic!("{prefix}: batch exceeded 120s"),
                        }
                    }
                }
            }
            Ok(())
        })
        .await
}

async fn collect(settings: &Settings) -> BenchResult<Report> {
    let mut report = Report::default();
    for &agents in &settings.agents {
        for parallel in [false, true] {
            for cancelled in [false, true] {
                runtime::collect(
                    settings,
                    agents,
                    parallel,
                    cancelled,
                    &mut report,
                )
                .await?;
            }
        }
    }
    report.validate()?;
    Ok(report)
}

/// 构建由统一构建锁拥有者完成；本入口只执行已构建映像。
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "100+真实业务样本；需临时输出及冻结映像身份"]
async fn performance_runtime() {
    let settings = Settings::read();
    let result = match &settings {
        Ok(settings) => {
            tokio::task::LocalSet::new()
                .run_until(collect(settings))
                .await
        }
        Err(error) => Err(error.clone()),
    };
    let passed = result.is_ok();
    report::publish(settings.as_ref().ok(), result)
        .expect("atomic performance result publication");
    assert!(
        passed,
        "runtime business correctness failed; see result JSON"
    );
}
