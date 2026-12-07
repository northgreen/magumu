//! F2：待批准调用的匹配错误终止该等待，角色更新结果与检查点一致。
#[path = "role_security_http/fixture.rs"]
mod fixture;

#[tokio::test]
async fn role_refresh_path_failure_closes_pending_call_and_commits_consistently()
 {
    tokio::task::LocalSet::new()
        .run_until(fixture::scenario("refresh"))
        .await;
}
