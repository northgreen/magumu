//! 2026：两个真实维护进程与四个受管检索主体竞争同一个隔离SQLite项目库
#[path = "fixtures/openness_agents.rs"]
mod openness_agents;
use composition_compat::{ExportObject, InterfaceId};
use composition_host::Application;
use magumu_knowledge::*;
use std::{
    cell::Cell,
    future::Future,
    path::Path,
    pin::Pin,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

struct Access(Cell<bool>);
impl SourceAuthority for Access {
    fn permits(&self, principal: &str, _: &SourceRef) -> bool {
        principal != "agent-2" || !self.0.get()
    }
}
fn project() -> ProjectIdentity {
    ProjectIdentity {
        repository: "openness-isolated-2026".into(),
        scope: "project".into(),
    }
}
fn open(path: &Path, access: Rc<Access>) -> KnowledgeStore {
    KnowledgeStore::open(path, project(), access).unwrap()
}
fn rounds(variable: &str, default: u64) -> u64 {
    let value =
        std::env::var(variable).map_or(default, |value| value.parse().unwrap());
    assert!(value >= 10, "并发观察至少需要10轮");
    value
}
struct Running(Rc<Cell<u64>>);
#[derive(Default)]
struct Children(Vec<std::process::Child>);
impl Drop for Children {
    fn drop(&mut self) {
        // 父断言失败或超时也必须收回两个真实进程，不能遗留后台写库者
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
struct LocalModel {
    active: Rc<Cell<u64>>,
    calls: Rc<Cell<u64>>,
}
impl MaintenanceModel for LocalModel {
    fn generate(
        &self,
        request: JobRequest,
        _: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = magumu_knowledge::Result<JobReply>> + '_>>
    {
        assert!(request.tool_allowlist.is_empty());
        self.active.set(self.active.get() + 1);
        self.calls.set(self.calls.get() + 1);
        let guard = Running(self.active.clone());
        Box::pin(async move {
            let _guard = guard;
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(JobReply {
                actions: vec![],
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 0,
                },
            })
        })
    }
}

#[test]
#[ignore = "仅由父测试启动，所有路径由临时目录传入"]
fn openness_maintenance_process() {
    let path = std::env::var("MAGUMU_OPENNESS_DB").unwrap();
    let holder = std::env::var("MAGUMU_OPENNESS_HOLDER").unwrap();
    let directory = Path::new(&path).parent().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let store = open(Path::new(&path), Rc::new(Access(Cell::new(false))));
        let active = Rc::new(Cell::new(0));
        let calls = Rc::new(Cell::new(0));
        let runner = MaintenanceRunner::new(
            store.clone(),
            "maintenance".into(),
            holder.clone(),
            Rc::new(LocalModel {
                active: active.clone(),
                calls: calls.clone(),
            }),
            None,
            Rc::new(SystemClock),
            MaintenanceConfig {
                enabled: true,
                model: "local-no-network".into(),
                lease_ms: 3000,
                max_request_tokens: 8,
                window_tokens: 1_000_000,
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::write(directory.join(format!("{holder}.ready")), "ready").unwrap();
        while !directory.join("start").exists() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let (mut published, mut cancelled, mut conflicts) = (0_u64, 0_u64, 0_u64);
        for iteration in 0..rounds("MAGUMU_OPENNESS_MAINTENANCE_ROUNDS", 1000) {
            runner.set_enabled(true);
            let pending = runner.run(JobKind::Verify, None);
            tokio::pin!(pending);
            let result = if iteration % 5 == 0 {
                tokio::select! {
                    result = &mut pending => result,
                    _ = tokio::time::sleep(Duration::from_millis(1)) => {
                        runner.set_enabled(false);
                        pending.await
                    }
                }
            } else {
                pending.await
            };
            match result {
                Ok(_) => published += 1,
                Err(Error::Cancelled) => cancelled += 1,
                Err(Error::LeaseLost) => conflicts += 1,
                Err(error) => panic!("维护进程出现非预期错误：{error}"),
            }
            assert_eq!(active.get(), 0, "成功、竞争及取消都不能遗留模型future");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        runner.set_enabled(false);
        assert_eq!(active.get(), 0);
        let statistics = serde_json::json!({
            "published": published, "cancelled": cancelled, "conflicts": conflicts,
            "calls": calls.get(), "active": active.get(),
        });
        std::fs::write(
            directory.join(format!("{holder}.json")),
            statistics.to_string(),
        )
        .unwrap();
    });
}

#[tokio::test]
async fn two_process_maintenance_cancellation_and_four_agent_search_observation()
 {
    tokio::task::LocalSet::new()
        .run_until(observe_concurrency())
        .await;
}
async fn observe_concurrency() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("isolated.sqlite");
    let access = Rc::new(Access(Cell::new(false)));
    let store = open(&path, access.clone());
    let source = SourceRef {
        project: project(),
        session: "isolated".into(),
        message: "source".into(),
        part: None,
        call: None,
        revision: 1,
        digest: "local-evidence".into(),
    };
    let entry = store
        .write(
            "owner",
            Draft {
                kind: EntryKind::Memory(Category::Architecture),
                content: "openness concurrency evidence".into(),
                sources: vec![source],
            },
        )
        .unwrap();
    let mut children = Children::default();
    for holder in ["worker-a", "worker-b"] {
        let child =
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "openness_maintenance_process",
                    "--ignored",
                    "--nocapture",
                ])
                .env("MAGUMU_OPENNESS_DB", &path)
                .env("MAGUMU_OPENNESS_HOLDER", holder)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
        children.0.push(child);
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        while !["worker-a.ready", "worker-b.ready"]
            .iter()
            .all(|file| temporary.path().join(file).exists())
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let agents = openness_agents::Agents::start(&app, temporary.path()).await;
    let mut readers = Vec::new();
    for index in 0..4 {
        let interface = InterfaceId {
            namespace: "test".into(),
            name: format!("knowledge_agent_{index}"),
            major: 1,
        };
        let contract = KnowledgeService::contract_at(interface.clone());
        let name = contract.interface.key();
        let service = Rc::new(KnowledgeService {
            store: store.clone(),
            principal: format!("agent-{index}"),
            embedding: None,
            reranker: None,
        });
        app.provide(contract, move |owner, executor| {
            let service = service.clone();
            let interface = interface.clone();
            Box::pin(async move {
                service.export_owned(&executor, owner.core_owner(), interface)
            })
        })
        .await
        .unwrap();
        let scope = app
            .scope_root(format!("search-agent-{index}"), vec![name.clone()])
            .await
            .unwrap();
        let client = KnowledgeServiceClient::new_at(
            scope.require(&name).await.unwrap(),
            scope.context(),
            InterfaceId {
                namespace: "test".into(),
                name: format!("knowledge_agent_{index}"),
                major: 1,
            },
        )
        .unwrap();
        let access = access.clone();
        readers.push(tokio::task::spawn_local(async move {
            let mut timings = Vec::new();
            let count = rounds("MAGUMU_OPENNESS_SEARCH_ROUNDS", 600);
            for iteration in 0..count {
                if index == 2 && iteration == count / 2 {
                    access.0.set(true);
                }
                let revoked = index == 2 && access.0.get();
                let start = Instant::now();
                let hits = client
                    .ctx_search(SearchQuery {
                        text: "openness".into(),
                        limit: 5,
                        offset: 0,
                        visible: vec![],
                        selection: Default::default(),
                    })
                    .await
                    .unwrap()
                    .unwrap();
                timings.push(start.elapsed().as_micros());
                if revoked {
                    assert!(hits.is_empty());
                } else {
                    assert_eq!(hits[0].entry.id, entry.id);
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
            drop(client);
            scope.close().await.unwrap();
            timings
        }));
    }
    let started = Instant::now();
    std::fs::write(temporary.path().join("start"), "start").unwrap();
    let mut timings = Vec::new();
    for reader in readers {
        timings.extend(reader.await.unwrap());
    }
    agents.finish().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let complete = children
                .0
                .iter_mut()
                .all(|child| child.try_wait().unwrap().is_some());
            if complete {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    for child in children.0.drain(..) {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut totals = [0_u64; 3];
    for holder in ["worker-a", "worker-b"] {
        let stats: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(
                temporary.path().join(format!("{holder}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(stats["active"], 0);
        for (index, field) in
            ["published", "cancelled", "conflicts"].iter().enumerate()
        {
            totals[index] += stats[field].as_u64().unwrap();
        }
    }
    assert!(totals.iter().all(|count| *count > 0), "{totals:?}");
    assert_eq!(
        totals.iter().sum::<u64>(),
        2 * rounds("MAGUMU_OPENNESS_MAINTENANCE_ROUNDS", 1000)
    );
    // 两个进程退出后立即取得原任务租约，直接验证取消/完成均释放SQLite租约
    let lease = store
        .acquire_lease("verify", "post-process", SystemClock.now_ms(), 3000)
        .unwrap();
    store.release_lease(&lease).unwrap();
    timings.sort_unstable();
    eprintln!(
        "OPENNESS concurrency seconds={:.2} searches={} published={} cancelled={} conflicts={} p50_us={} p95_us={} p99_us={}",
        started.elapsed().as_secs_f64(),
        timings.len(),
        totals[0],
        totals[1],
        totals[2],
        timings[timings.len() / 2],
        timings[timings.len() * 95 / 100],
        timings[timings.len() * 99 / 100]
    );
    app.request_shutdown();
    for root in app
        .status()
        .await
        .unwrap()
        .fibers
        .iter()
        .filter(|fiber| fiber.parent.is_none())
    {
        app.retire(root.id).await.unwrap();
    }
    assert!(app.status().await.unwrap().fibers.is_empty());
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    eprintln!(
        "OPENNESS concurrency scopes=0 endpoints=0 active_models=0 verify_lease=reacquired"
    );
}
