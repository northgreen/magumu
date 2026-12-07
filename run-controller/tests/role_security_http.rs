//! F1：真实 HTTP、根任务交接与 Journal 恢复保留来源角色的拒绝。
#[path = "role_security_http/fixture.rs"]
mod fixture;

#[tokio::test]
async fn model_handoff_keeps_source_role_denial_on_root_task() {
    tokio::task::LocalSet::new()
        .run_until(fixture::scenario("handoff"))
        .await;
}
