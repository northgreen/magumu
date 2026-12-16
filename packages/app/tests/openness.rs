//! 2026：未知状态权威经生产Graph和真实外部Lua迁移，不注册宿主产品白名单
#[path = "fixtures/openness_journal_gate.rs"]
mod openness_journal_gate;
#[path = "fixtures/openness_native_test.rs"]
mod openness_native_test;
#[path = "fixtures/openness_support.rs"]
mod openness_support;
#[allow(dead_code)]
#[path = "../../test-support/language.rs"]
mod test_language;
use composition_compat::{
    ComponentValue, ExportObject, GuestContext, Result, component_interface,
};
use composition_host::{
    Application,
    authority::{Authority, AuthorityState, AuthorityStatus},
    graph::{GraphAuthority, GraphControlClient},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Debug, PartialEq, ComponentValue)]
#[component_value(name = "plugin.scheduler_snapshot", version = 2026)]
struct SchedulerSnapshot {
    version: String,
    completed: u64,
    queue: Vec<String>,
}
struct SchedulerState(Rc<Cell<u64>>);
#[component_interface(
    namespace = "plugin",
    name = "scheduler_state",
    version = 1
)]
impl SchedulerState {
    pub fn advance(&self) -> Result<SchedulerSnapshot> {
        self.0.set(self.0.get() + 1);
        self.snapshot()
    }
    pub fn snapshot(&self) -> Result<SchedulerSnapshot> {
        Ok(SchedulerSnapshot {
            version: "scheduler-v2026".into(),
            completed: self.0.get(),
            queue: vec!["persisted-job".into()],
        })
    }
}

#[tokio::test]
async fn unknown_scheduler_migration_rejects_bad_version_and_import_before_atomic_cutover()
 {
    tokio::task::LocalSet::new()
        .run_until(check_unknown_state())
        .await;
}
async fn check_unknown_state() {
    let app = Application::new();
    test_language::install(&app).await;
    let stable = app.scope_root("unknown-state-owner", vec![]).await.unwrap();
    let completed = Rc::new(Cell::new(40));
    let state = Rc::new(SchedulerState(completed.clone()));
    let source = state
        .clone()
        .export(&app.executor(), stable.context())
        .unwrap();
    let snapshot_state = state.clone();
    let authority = Authority::new(vec![source], move |_| {
        let state = snapshot_state.clone();
        Box::pin(async move { state.snapshot()?.into_value() })
    })
    .unwrap();
    authority
        .install_facade(&app, &stable.context(), "late_scheduler", vec![])
        .await
        .unwrap();
    let issuer = GraphAuthority::new(app.clone());
    let grant = issuer.approve_graph_control(stable.context()).unwrap();
    let graph = GraphControlClient::new(grant.control.object, stable.context())
        .unwrap();
    let name = SchedulerState::interface_id().key();
    let protocol = Authority::contract("late_scheduler");
    let missing = composition_host::authority::Transition::discover(
        &app,
        std::slice::from_ref(&name),
    )
    .await;
    assert!(
        matches!(missing, Err(composition_compat::Error::InvalidDefinition(message))
        if message.contains("迁移协议")),
        "不能通过省略未知权威协议绕过迁移"
    );
    let caller = app
        .scope_root(
            "observe-unknown",
            vec![name.clone(), protocol.interface.key()],
        )
        .await
        .unwrap();
    let original = app.provider(&name).await.unwrap().unwrap();
    let old_client = scheduler(&caller.context()).await;
    assert_eq!(old_client.advance().await.unwrap().completed, 41);
    let transfer = caller.require(&protocol.interface.key()).await.unwrap();
    transfer
        .invoke(
            &caller.context(),
            "quiesce",
            vec![0_u64.into_value().unwrap()],
        )
        .await
        .unwrap();
    transfer
        .invoke(&caller.context(), "drain", vec![])
        .await
        .unwrap();
    let exported = transfer
        .invoke(&caller.context(), "export_state", vec![])
        .await
        .unwrap();
    let mut wrong_subject =
        AuthorityState::from_value(exported.clone()).unwrap();
    wrong_subject.identity += 1;
    assert!(
        transfer
            .invoke(
                &caller.context(),
                "validate_state",
                vec![wrong_subject.into_value().unwrap()],
            )
            .await
            .is_err(),
        "领域版本正确也不能伪造连续性主体"
    );
    let mut missing_service = AuthorityState::from_value(exported).unwrap();
    missing_service.services.clear();
    assert!(
        transfer
            .invoke(
                &caller.context(),
                "import_state",
                vec![missing_service.into_value().unwrap()],
            )
            .await
            .is_err(),
        "状态导入不能缺少原服务对象"
    );
    transfer
        .invoke(
            &caller.context(),
            "abort",
            vec![0_u64.into_value().unwrap()],
        )
        .await
        .unwrap();
    let definition = openness_support::definition(
        "unknown-scheduler",
        include_str!("fixtures/openness_facade.lua"),
        vec![SchedulerState::contract(), protocol.clone()],
    );
    let revision = graph.define(0, definition).await.unwrap().unwrap();

    // 两种失败都在返回错误时已经恢复旧权威；不能靠下一次调度的Drop兜底
    for (version, fail_import) in
        [("wrong-v2026", false), ("scheduler-v2026", true)]
    {
        let inputs =
            openness_support::migration_inputs(version, fail_import, &name);
        let candidate = graph
            .prepare(revision, "unknown-scheduler".into(), inputs)
            .await
            .unwrap()
            .unwrap();
        assert!(graph.replace(revision, candidate).await.unwrap().is_err());
        let status = AuthorityStatus::from_value(
            transfer
                .invoke(&caller.context(), "status", vec![])
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!status.quiesced, "失败返回前必须解除冻结");
        assert_eq!(status.in_flight, 0);
        assert_eq!(app.provider(&name).await.unwrap().unwrap(), original);
        assert_eq!(old_client.snapshot().await.unwrap().completed, 41);
        assert!(graph.discard(candidate).await.unwrap().unwrap());
    }
    let inputs =
        openness_support::migration_inputs("scheduler-v2026", false, &name);
    let candidate = graph
        .prepare(revision, "unknown-scheduler".into(), inputs)
        .await
        .unwrap()
        .unwrap();
    let instance = graph.replace(revision, candidate).await.unwrap().unwrap();
    assert_ne!(app.provider(&name).await.unwrap().unwrap(), original);
    assert!(
        old_client.snapshot().await.is_err(),
        "旧epoch不能重新关联到新门面"
    );
    drop(old_client);
    drop(transfer);
    caller.close().await.unwrap();
    let caller = app
        .scope_root(
            "observe-new-unknown",
            vec![name.clone(), protocol.interface.key()],
        )
        .await
        .unwrap();
    let current = scheduler(&caller.context()).await;
    let observed = current.advance().await.unwrap();
    assert_eq!(observed.completed, 42);
    assert_eq!(observed.queue, vec!["persisted-job"]);
    assert_eq!(completed.get(), 42, "仍由同一稳定单写者执行");
    let current_transfer =
        caller.require(&protocol.interface.key()).await.unwrap();
    let status = AuthorityStatus::from_value(
        current_transfer
            .invoke(&caller.context(), "status", vec![])
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!status.quiesced);
    assert_eq!(status.revision, 4);

    // 撤权作用于已经取得的Lua对象，不能因换一个调用者而复活
    issuer.revoke(grant.id).unwrap();
    assert!(matches!(
        current.snapshot().await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    drop(current);
    drop(current_transfer);
    drop(graph);
    drop(issuer);
    drop(authority);
    drop(state);
    caller.close().await.unwrap();
    openness_support::assert_drained(&app, instance).await;
}
async fn scheduler(context: &GuestContext) -> SchedulerStateClient {
    SchedulerStateClient::new(
        context
            .require_object(&SchedulerState::interface_id().key())
            .await
            .unwrap(),
        context.clone(),
    )
    .unwrap()
}

#[tokio::test]
async fn production_policy_context_and_theme_are_replaceable_from_lua() {
    tokio::task::LocalSet::new()
        .run_until(openness_support::check_product_contracts())
        .await;
}

#[tokio::test]
async fn native_journal_strategy_persists_and_revokes_without_host_rebuild() {
    tokio::task::LocalSet::new()
        .run_until(openness_native_test::check_native_persistence())
        .await;
}

#[tokio::test]
async fn live_journal_replacement_preserves_actor_storage_and_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(30),
            check_live_journal(),
        ))
        .await
        .expect("Journal迁移、Actor命令与根清理必须全部完成");
}

async fn check_live_journal() {
    use magumu_run_controller::{Journal, Tools};
    use std::collections::BTreeMap;

    let app = Application::new();
    test_language::install(&app).await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("live-journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let client = magumu_run_controller::start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([(
            "demo".into(),
            Rc::new(magumu_run_controller::DemoModel)
                as Rc<dyn magumu_run_controller::Model>,
        )]),
        Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .map(|started| started.client)
    .unwrap();
    let first = create_journal_agent(&client, directory.path(), "before").await;
    let before = client.snapshot().await.unwrap();
    let engine = app.provider("agent.coordinator_engine/v6").await.unwrap();
    let storage = app.provider("agent.journal_storage/v3").await.unwrap();
    let old = app.provider("agent.journal/v3").await.unwrap();
    let stable = app
        .scope_root("journal-migration-subject", vec![])
        .await
        .unwrap();
    let issuer = GraphAuthority::new(app.clone());
    let grant = issuer.approve_graph_control(stable.context()).unwrap();
    let graph = GraphControlClient::new(grant.control.object, stable.context())
        .unwrap();
    let protocol = Authority::contract("journal");
    let definition = openness_support::definition(
        "live-journal",
        include_str!("fixtures/openness_facade.lua"),
        vec![
            magumu_run_controller::components::journal::contract(),
            protocol,
        ],
    );
    let revision = graph.define(0, definition).await.unwrap().unwrap();

    // 校验失败和import失败都须同步恢复旧权威，Actor不能收到shutdown
    for (version, fail_import) in
        [("wrong-v2026", false), ("journal-v2026", true)]
    {
        let candidate = graph
            .prepare(
                revision,
                "live-journal".into(),
                journal_inputs(version, fail_import),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(graph.replace(revision, candidate).await.unwrap().is_err());
        assert_eq!(app.provider("agent.journal/v3").await.unwrap(), old);
        assert_eq!(
            app.provider("agent.coordinator_engine/v6").await.unwrap(),
            engine
        );
        let state = client.snapshot().await.unwrap();
        assert!(state.agents.contains_key(&first));
        create_journal_agent(&client, directory.path(), version).await;
        assert!(graph.discard(candidate).await.unwrap().unwrap());
    }
    let candidate = graph
        .prepare(
            revision,
            "live-journal".into(),
            journal_inputs("journal-v2026", false),
        )
        .await
        .unwrap()
        .unwrap();
    let instance = graph.replace(revision, candidate).await.unwrap().unwrap();
    assert_ne!(app.provider("agent.journal/v3").await.unwrap(), old);
    assert_eq!(
        app.provider("agent.coordinator_engine/v6").await.unwrap(),
        engine
    );
    assert_eq!(
        app.provider("agent.journal_storage/v3").await.unwrap(),
        storage
    );
    let second = create_journal_agent(&client, directory.path(), "after").await;
    let after = client.snapshot().await.unwrap();
    assert!(after.sequence > before.sequence);
    assert!(after.agents.contains_key(&first));
    assert!(after.agents.contains_key(&second));
    assert_eq!(after.runs.len(), before.runs.len(), "迁移不能重放Run");
    let persisted = last_journal_snapshot(&path);
    assert!(
        persisted.agents.contains_key(&second),
        "命令确认必须已真实落盘"
    );

    // 对已经取得的真实策略对象撤权，错误类型和未写入均可观察
    let caller = app
        .scope_root("journal-revocation-probe", vec!["agent.journal/v3".into()])
        .await
        .unwrap();
    let held = caller.require("agent.journal/v3").await.unwrap();
    let generation = Journal::durable_generation(&path).unwrap();
    issuer.revoke(grant.id).unwrap();
    assert!(matches!(
        held.invoke(
            &caller.context(),
            "append",
            vec![
                after.into_value().unwrap(),
                Option::<std::collections::BTreeMap<String, usize>>::None
                    .into_value()
                    .unwrap(),
            ]
        )
        .await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert_eq!(Journal::durable_generation(&path).unwrap(), generation);
    drop(held);
    caller.close().await.unwrap();
    drop(graph);
    drop(issuer);

    // 根清理沿稳定存储依赖落盘，即使策略授权已撤回也不丢最终检查点
    openness_support::assert_drained(&app, instance).await;
    let final_snapshot = last_journal_snapshot(&path);
    assert!(final_snapshot.agents.contains_key(&second));
    assert!(final_snapshot.sequence >= persisted.sequence);
    assert!(client.snapshot().await.is_err(), "最终才关闭Actor");
    let (_journal, restored) = Journal::open(&path).unwrap();
    assert!(
        restored.agents.contains_key(&second),
        "存储锁必须已回收且可恢复"
    );
}

fn journal_inputs(
    version: &str,
    fail_import: bool,
) -> composition_compat::Value {
    use composition_compat::Value;
    Value::Map(
        std::collections::BTreeMap::from([
            ("authority".into(), Value::String("journal".into())),
            ("version".into(), Value::String(version.into())),
            ("fail_import".into(), Value::Bool(fail_import)),
            (
                "services".into(),
                Value::List(vec![Value::String("agent.journal/v3".into())]),
            ),
        ])
        .into(),
    )
}

async fn create_journal_agent(
    client: &magumu_run_controller::Client,
    path: &std::path::Path,
    name: &str,
) -> u64 {
    client
        .command(magumu_run_controller::Command::CreateAgent {
            name: name.into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: path.into(),
        })
        .await
        .unwrap()
}

fn last_journal_snapshot(
    path: &std::path::Path,
) -> magumu_run_controller::Snapshot {
    magumu_run_controller::Journal::read_latest(path).unwrap()
}

#[tokio::test]
async fn journal_inflight_append_drains_before_cutover_and_queued_actor_write_survives()
 {
    check_gated_journal_with_deadline(false).await;
}

#[tokio::test]
async fn journal_inflight_import_failure_unfreezes_old_policy_and_preserves_actor()
 {
    check_gated_journal_with_deadline(true).await;
}

async fn check_gated_journal_with_deadline(fail_import: bool) {
    // 首次编译和构建锁等待属于夹具准备，业务期限只覆盖真实切换与回收。
    let _language = test_language::library_path();
    tokio::task::LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(30),
            check_gated_journal(fail_import),
        ))
        .await
        .expect("append、import两道显式门及根清理必须完成");
}

async fn check_gated_journal(fail_import: bool) {
    use openness_journal_gate::{Gate, GateControl, GateControlClient};
    use std::collections::BTreeMap;

    // 准备：门面使用生产Authority，受控服务仍转交生产storage落盘。
    let app = Application::new();
    test_language::install(&app).await;
    let owner = app.scope_root("journal-gate-owner", vec![]).await.unwrap();
    let (authority, transfer) =
        openness_journal_gate::install(&app, owner.context(), Gate::new())
            .await;
    let observer = app
        .scope_root(
            "journal-gate-observer",
            vec![GateControl::interface_id().key()],
        )
        .await
        .unwrap();
    let gate = GateControlClient::new(
        observer
            .require(&GateControl::interface_id().key())
            .await
            .unwrap(),
        observer.context(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gated.jsonl");
    let (journal, snapshot) =
        magumu_run_controller::Journal::open(&path).unwrap();
    // open直接写入恢复快照，不经过随后安装的策略append。
    let initial_sequence = snapshot.sequence;
    let initial_generation =
        magumu_run_controller::Journal::durable_generation(&path).unwrap();
    assert_eq!(initial_generation, 1);
    assert_eq!(last_journal_snapshot(&path).sequence, initial_sequence);
    let client = magumu_run_controller::start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([(
            "demo".into(),
            Rc::new(magumu_run_controller::DemoModel)
                as Rc<dyn magumu_run_controller::Model>,
        )]),
        magumu_run_controller::Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .map(|started| started.client)
    .unwrap();
    let baseline = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        create_journal_agent(&client, directory.path(), "baseline"),
    )
    .await
    .expect("基线 Agent 必须完成持久确认");
    let before = client.snapshot().await.unwrap();
    let baseline_generation =
        magumu_run_controller::Journal::durable_generation(&path).unwrap();
    let old = app.provider("agent.journal/v3").await.unwrap();
    let engine = app.provider("agent.coordinator_engine/v6").await.unwrap();
    let storage = app.provider("agent.journal_storage/v3").await.unwrap();
    let issuer = GraphAuthority::new(app.clone());
    let grant = issuer.approve_graph_control(owner.context()).unwrap();
    let graph = Rc::new(
        GraphControlClient::new(grant.control.object, owner.context()).unwrap(),
    );
    let mut definition = openness_support::definition(
        "gated-journal",
        openness_journal_gate::source(),
        vec![
            magumu_run_controller::components::journal::contract(),
            Authority::contract("journal"),
        ],
    );
    definition.requires = vec![composition_compat::Requirement::required(
        GateControl::contract(),
    )];
    let revision = graph.define(0, definition).await.unwrap().unwrap();
    // 触发：第一条命令已进入真实Authority，但尚未碰生产文件。
    gate.arm().await.unwrap();
    let first = spawn_journal_agent(&client, directory.path(), "in-flight");
    let sequence =
        tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
            .await
            .expect("首笔写入必须抵达 append 门")
            .unwrap();
    assert!(sequence > before.sequence);
    // 创建 Agent 会装配子图；在写入门内冻结其装配后的发现水位。
    let candidate = graph
        .prepare(
            revision,
            "gated-journal".into(),
            journal_inputs("journal-v2026", fail_import),
        )
        .await
        .unwrap()
        .unwrap();
    let mut replacing = {
        let graph = graph.clone();
        tokio::task::spawn_local(async move {
            graph.replace(revision, candidate).await.unwrap()
        })
    };
    let context = observer.context();
    tokio::select! {
        result = &mut replacing => {
            panic!("旧策略排空前替换已返回：{result:?}");
        }
        () = openness_journal_gate::wait_quiesced(&transfer, &context) => {}
    }
    assert!(!first.is_finished(), "落盘前不能确认Actor命令");
    assert!(!replacing.is_finished(), "drain不能越过在途append");
    assert_eq!(app.provider("agent.journal/v3").await.unwrap(), old);
    assert_eq!(
        magumu_run_controller::Journal::durable_generation(&path).unwrap(),
        baseline_generation
    );
    let observation = gate.observation().await.unwrap();
    assert!(observation.exported.is_empty());
    assert!(observation.imported.is_empty());

    // Actor继续接收第二条命令；有序提交泵不得把它越过第一条写入。
    let second = spawn_journal_agent(&client, directory.path(), "queued");
    let queued = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_journal_agent(&client, "queued"),
    )
    .await
    .expect("首笔写入等待期间 Actor 必须受理第二条命令");
    assert!(!second.is_finished());
    assert_eq!(
        magumu_run_controller::Journal::durable_generation(&path).unwrap(),
        baseline_generation
    );
    gate.release().await.unwrap();
    let importing = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        gate.importing(),
    )
    .await
    .expect("写入排空后必须抵达 import 门")
    .unwrap();
    assert_eq!(importing, sequence);
    let first = first.await.unwrap();
    let persisted = last_journal_snapshot(&path);
    assert_eq!(persisted.sequence, sequence);
    assert_eq!(
        magumu_run_controller::Journal::durable_generation(&path).unwrap(),
        baseline_generation + 1
    );
    assert!(persisted.agents.contains_key(&first));
    assert!(!persisted.agents.contains_key(&queued));

    // import门让第二次append确定进入旧策略冻结窗口，随后才允许cutover。
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_journal_append_scope(&app),
    )
    .await
    .expect("第二笔写入必须进入冻结策略的调用作用域");
    assert!(!second.is_finished());
    assert!(!replacing.is_finished());
    assert_eq!(app.provider("agent.journal/v3").await.unwrap(), old);
    let frozen =
        openness_journal_gate::status(&transfer, &observer.context()).await;
    assert!(frozen.quiesced);
    assert_eq!(frozen.in_flight, 0);
    assert_eq!(gate.observation().await.unwrap().exported, vec![sequence]);
    gate.release_import().await.unwrap();
    let replaced = replacing.await.unwrap();
    let instance = if fail_import {
        let error = replaced.unwrap_err();
        assert!(
            matches!(error,
                composition_host::graph::GraphFailure::Assembly { ref message }
                if message.contains("journal_gate_import_rejected")
            ),
            "导入失败须保留结构化Assembly错误：{error:?}"
        );
        assert_eq!(app.provider("agent.journal/v3").await.unwrap(), old);
        let resumed =
            openness_journal_gate::status(&transfer, &observer.context()).await;
        assert!(!resumed.quiesced, "失败返回前已恢复旧权威");
        assert!(graph.discard(candidate).await.unwrap().unwrap());
        0
    } else {
        let instance = replaced.unwrap();
        assert_ne!(app.provider("agent.journal/v3").await.unwrap(), old);
        instance
    };
    assert_eq!(second.await.unwrap(), queued);
    assert_eq!(
        app.provider("agent.coordinator_engine/v6").await.unwrap(),
        engine
    );
    assert_eq!(
        app.provider("agent.journal_storage/v3").await.unwrap(),
        storage
    );

    // 新命令必须经过当前策略；状态、严格递增序号和持久代次一并核对。
    let after =
        create_journal_agent(&client, directory.path(), "after-gate").await;
    let state = client.snapshot().await.unwrap();
    for id in [baseline, first, queued, after] {
        assert!(state.agents.contains_key(&id));
    }
    assert_eq!(state.runs.len(), before.runs.len(), "没有重放Run");
    let persisted = last_journal_snapshot(&path);
    assert_eq!(persisted.sequence, state.sequence);
    assert!(persisted.agents.contains_key(&after));
    let observation = gate.observation().await.unwrap();
    assert_eq!(observation.imported, vec![sequence]);
    assert!(
        observation
            .completed
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    );
    assert_eq!(observation.completed.last(), Some(&state.sequence));
    if fail_import {
        assert!(observation.policy.is_empty());
    } else {
        assert!(observation.policy.contains(&state.sequence));
    }
    assert_eq!(
        magumu_run_controller::Journal::durable_generation(&path).unwrap(),
        initial_generation
            + u64::try_from(observation.completed.len()).unwrap(),
        "恢复持久根之后每次策略append恰好提交一次"
    );

    // 回收：既检查Actor最终落盘，也确认独占锁和所有受管端点释放。
    drop(gate);
    drop(transfer);
    drop(graph);
    drop(issuer);
    drop(authority);
    observer.close().await.unwrap();
    openness_support::assert_drained(&app, instance).await;
    assert!(client.snapshot().await.is_err());
    let (_journal, restored) =
        magumu_run_controller::Journal::open(&path).unwrap();
    for id in [baseline, first, queued, after] {
        assert!(restored.agents.contains_key(&id));
    }
}

fn spawn_journal_agent(
    client: &magumu_run_controller::Client,
    path: &std::path::Path,
    name: &str,
) -> tokio::task::JoinHandle<u64> {
    let client = client.clone();
    let path = path.to_owned();
    let name = name.to_owned();
    tokio::task::spawn_local(async move {
        create_journal_agent(&client, &path, &name).await
    })
}

async fn wait_journal_agent(
    client: &magumu_run_controller::Client,
    name: &str,
) -> u64 {
    loop {
        let snapshot = client.snapshot().await.unwrap();
        if let Some(agent) =
            snapshot.agents.values().find(|agent| agent.name == name)
        {
            return agent.id;
        }
        tokio::task::yield_now().await;
    }
}

async fn wait_journal_append_scope(app: &Application) {
    loop {
        let snapshot = app.status().await.unwrap();
        // pending_effects是已登记的资源回执数；只读append没有undo回执。
        // 冻结中的实际调用须观察InFlight，不能把回执数当在途调用数。
        if snapshot.fibers.iter().any(|fiber| {
            fiber.name == "journal.append"
                && fiber.blockers.iter().any(|blocker| {
                    matches!(
                        blocker,
                        composition_core::Blocker::InFlight { .. }
                    )
                })
        }) {
            return;
        }
        tokio::task::yield_now().await;
    }
}
