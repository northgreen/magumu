//! 2026：未知状态权威经生产Graph和真实外部Lua迁移，不注册宿主产品白名单
#[path = "fixtures/openness_native_test.rs"]
mod openness_native_test;
#[path = "fixtures/openness_support.rs"]
mod openness_support;
#[allow(dead_code)]
#[path = "../../test-support/language.rs"]
mod test_language;
use composition_compat::{ComponentValue, ExportObject, GuestContext, Result, component_interface};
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
#[component_interface(namespace = "plugin", name = "scheduler_state", version = 1)]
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
async fn unknown_scheduler_migration_rejects_bad_version_and_import_before_atomic_cutover() {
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
    let graph = GraphControlClient::new(grant.control.object, stable.context()).unwrap();
    let name = SchedulerState::interface_id().key();
    let protocol = Authority::contract("late_scheduler");
    let missing =
        composition_host::authority::Transition::discover(&app, std::slice::from_ref(&name)).await;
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
    let mut wrong_subject = AuthorityState::from_value(exported.clone()).unwrap();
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
    for (version, fail_import) in [("wrong-v2026", false), ("scheduler-v2026", true)] {
        let inputs = openness_support::migration_inputs(version, fail_import, &name);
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
    let inputs = openness_support::migration_inputs("scheduler-v2026", false, &name);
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
    let current_transfer = caller.require(&protocol.interface.key()).await.unwrap();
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
