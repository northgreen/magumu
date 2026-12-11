//! 真实Actor/Run/Journal链在固定工作域执行，多Agent共享线程预算。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use std::thread::ThreadId;
use tracing::field::{Field, Visit};
use tracing_subscriber::{Layer, layer::SubscriberExt};

#[derive(Clone, Default)]
struct Observed(Arc<Mutex<Vec<(u64, u64, ThreadId)>>>);
#[derive(Default)]
struct Fields {
    domain_event: bool,
    agent: u64,
    domain: u64,
}
impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "event" {
            self.domain_event = value == "agent_execution_domain";
        }
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "agent" => self.agent = value,
            "domain" => self.domain = value,
            _ => {}
        }
    }
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}
impl<S: tracing::Subscriber> Layer<S> for Observed {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.domain_event {
            self.0.lock().unwrap().push((
                fields.agent,
                fields.domain,
                std::thread::current().id(),
            ));
        }
    }
}
fn observer() -> Observed {
    static OBSERVER: OnceLock<Observed> = OnceLock::new();
    OBSERVER
        .get_or_init(|| {
            let observer = Observed::default();
            tracing::subscriber::set_global_default(
                tracing_subscriber::registry().with(observer.clone()),
            )
            .unwrap();
            observer
        })
        .clone()
}

struct ParallelModel {
    gate: Arc<tokio::sync::Barrier>,
    started: Arc<AtomicUsize>,
    #[cfg(target_os = "linux")]
    os_threads: Arc<Mutex<OsThreads>>,
}
impl Model for ParallelModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let gate = self.gate.clone();
        let started = self.started.clone();
        #[cfg(target_os = "linux")]
        let os_threads = self.os_threads.clone();
        Box::pin(async move {
            #[cfg(target_os = "linux")]
            os_threads.lock().unwrap().sample();
            started.fetch_add(1, Ordering::AcqRel);
            // 所有Run到达真实模型边缘后才放行，证明跨域调用同时在途。
            tokio::select! {
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                _ = gate.wait() => {}
            }
            DemoModel.generate(request, events, cancel).await
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4,
        max_shrink_iters: 0,
        ..ProptestConfig::default()
    })]
    #[test]
    fn many_agents_share_fixed_workers_and_drain(
        count in 4usize..=12,
        text in "[a-zA-Z一-龥]{1,32}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            // 每例固定覆盖两端，再运行随机规模，文本仍由属性生成器产生。
            scenario(4, text.clone()).await;
            scenario(12, text.clone()).await;
            scenario(count, text).await;
        }));
    }
}

async fn scenario(count: usize, text: String) {
    let observed = observer();
    observed.0.lock().unwrap().clear();
    let main = std::thread::current().id();
    let root = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(composition_host::ExecutionSettings {
        workers: 2,
        ..Default::default()
    })
    .await
    .unwrap();
    let domains = app.workers().unwrap();
    assert_eq!(domains.len(), 2);
    let threads = domains
        .iter()
        .map(|d| d.thread_id())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(threads.len(), 2);
    assert!(!threads.contains(&main));
    #[cfg(target_os = "linux")]
    let os_threads = Arc::new(Mutex::new(OsThreads::discover(&app).await));
    let (journal, snapshot) =
        Journal::open(&root.path().join("journal.jsonl")).unwrap();
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    config.max_agents = count;
    config.max_per_model = Some(count);
    // 夹具只写短Journal；保持全局磁盘准入，逐任务申请按实际规模设置。
    config.resources.task_disk_bytes =
        std::num::NonZeroU64::new(1 << 20).unwrap();
    let generated = Arc::new(AtomicUsize::new(0));
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([(
            "test".into(),
            Rc::new(ParallelModel {
                gate: Arc::new(tokio::sync::Barrier::new(count)),
                started: generated.clone(),
                #[cfg(target_os = "linux")]
                os_threads: os_threads.clone(),
            }) as Rc<dyn Model>,
        )]),
        Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    let mut turns = BTreeSet::new();
    for index in 0..count {
        #[cfg(target_os = "linux")]
        os_threads.lock().unwrap().sample();
        // 实现者角色具有写权限；独立根保持原工作区写互斥契约。
        let workspace = root.path().join(format!("agent-{index}"));
        std::fs::create_dir(&workspace).unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: format!("worker-agent-{index}"),
                role: "implementer".into(),
                model: "test".into(),
                workspace,
            })
            .await
            .unwrap();
        turns.insert(
            client
                .command(Command::SendMessage {
                    agent,
                    text: text.clone(),
                    blocks: vec![],
                })
                .await
                .unwrap(),
        );
    }
    let mut events = client.subscribe();
    let completion =
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            #[cfg(target_os = "linux")]
            let mut sampling =
                tokio::time::interval(std::time::Duration::from_millis(1));
            loop {
                #[cfg(target_os = "linux")]
                os_threads.lock().unwrap().sample();
                let snapshot = client.snapshot().await.unwrap();
                if turns
                    .iter()
                    .all(|id| snapshot.turns[id].execution.state.terminal())
                {
                    for turn in &turns {
                        assert_eq!(
                            snapshot.turns[turn].execution.state,
                            TaskState::Completed
                        );
                    }
                    break;
                }
                #[cfg(target_os = "linux")]
                tokio::select! {
                    event = events.recv() => { event.unwrap(); }
                    _ = sampling.tick() => {}
                }
                #[cfg(not(target_os = "linux"))]
                events.recv().await.unwrap();
            }
        })
        .await;
    if let Err(error) = completion {
        let snapshot = client.snapshot().await.unwrap();
        let runs = snapshot
            .runs
            .values()
            .map(|run| (run.id, run.agent, &run.state, &run.error))
            .collect::<Vec<_>>();
        panic!(
            "{error}: generated={}/{count}, runs={runs:?}, domains={:?}",
            generated.load(Ordering::Acquire),
            observed.0.lock().unwrap()
        );
    }
    let facts = observed.0.lock().unwrap().clone();
    assert_eq!(facts.len(), count);
    let used = facts
        .iter()
        .map(|(_, _, thread)| *thread)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(used, threads);
    assert!(facts.iter().all(|(_, _, thread)| *thread != main));
    assert_eq!(app.workers().unwrap().len(), 2);
    client.shutdown().await.unwrap();
    #[cfg(target_os = "linux")]
    os_threads.lock().unwrap().sample();
    #[cfg(target_os = "linux")]
    {
        let shutdown = app.shutdown();
        tokio::pin!(shutdown);
        let mut sampling =
            tokio::time::interval(std::time::Duration::from_millis(1));
        loop {
            tokio::select! {
                result = &mut shutdown => { result.unwrap(); break; }
                _ = sampling.tick() => {
                    os_threads.lock().unwrap().record(linux_tasks());
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    app.shutdown().await.unwrap();
    #[cfg(target_os = "linux")]
    os_threads.lock().unwrap().assert_joined(count);
    assert!(app.workers().is_none());
    assert_eq!(app.compute().status().active, 0);
}

/// Linux真实任务采样；其他平台仅运行原有域/Run断言。
#[cfg(target_os = "linux")]
struct OsThreads {
    workers: BTreeSet<u32>,
    peak: BTreeMap<u32, String>,
    samples: usize,
}

#[cfg(target_os = "linux")]
impl OsThreads {
    async fn discover(app: &Application) -> Self {
        let scope = app.scope("os-thread-observer", vec![]).await.unwrap();
        let mut workers = BTreeSet::new();
        for domain in app.workers().unwrap() {
            let value = scope
                .context()
                .execute(domain.dispatcher(), |_| {
                    Box::pin(async {
                        // 在目标线程内读取内核身份，std ThreadId仅用于原亲和断言。
                        let path =
                            std::fs::read_link("/proc/thread-self").unwrap();
                        let tid = path.file_name().unwrap().to_str().unwrap();
                        Ok(composition_compat::Effect::read(
                            composition_compat::Value::String(tid.into()),
                        ))
                    })
                })
                .await
                .unwrap();
            assert!(workers.insert(value.string().unwrap().parse().unwrap()));
        }
        scope.close().await.unwrap();
        assert_eq!(workers.len(), 2);
        let mut observed = Self {
            workers,
            peak: BTreeMap::new(),
            samples: 0,
        };
        observed.sample();
        observed
    }

    fn sample(&mut self) {
        let tasks = linux_tasks();
        assert!(
            self.workers.iter().all(|tid| tasks.contains_key(tid)),
            "模型运行期间两个真实worker TID必须存活: {:?}",
            self.workers
        );
        let named_workers = tasks
            .iter()
            .filter(|(_, name)| name.starts_with("compat-"))
            .map(|(tid, _)| *tid)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            named_workers, self.workers,
            "Agent增长期间OS worker集合必须保持固定"
        );
        self.record(tasks);
    }

    fn record(&mut self, tasks: BTreeMap<u32, String>) {
        self.samples += 1;
        if tasks.len() > self.peak.len() {
            self.peak = tasks;
        }
    }

    fn assert_joined(&self, agents: usize) {
        for tid in &self.workers {
            assert_eq!(
                std::fs::metadata(format!("/proc/self/task/{tid}"))
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::NotFound,
                "shutdown已join，worker {tid} 应立即消失"
            );
        }
        let other = self
            .peak
            .iter()
            .filter(|(tid, _)| !self.workers.contains(tid))
            .collect::<BTreeMap<_, _>>();
        eprintln!(
            "Linux agents={agents} worker_tids={:?} observed_process_peak={} \
            samples={} non_worker_at_peak={other:?} after_join={:?}",
            self.workers,
            self.peak.len(),
            self.samples,
            linux_tasks()
        );
    }
}

#[cfg(target_os = "linux")]
fn linux_tasks() -> BTreeMap<u32, String> {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let tid = entry.file_name().to_str().unwrap().parse().unwrap();
            // Tokio阻塞线程可能在读取comm前退出；目录项仍计入本次采样。
            let comm = match std::fs::read_to_string(entry.path().join("comm"))
            {
                Ok(comm) => comm.trim().to_owned(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    "exited-during-sample".into()
                }
                Err(error) => panic!("读取task comm失败: {error}"),
            };
            (tid, comm)
        })
        .collect()
}
