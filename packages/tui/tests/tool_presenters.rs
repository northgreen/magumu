//! 展示只影响UI；四个场景独立验证卸载、坏数据、超时负缓存和原生代码租约
#[path = "tool_presenters/dual.rs"]
mod dual;
#[path = "tool_presenters/fixture.rs"]
mod fixture;
#[path = "tool_presenters/fs_list.rs"]
mod fs_list;
#[path = "tool_presenters/native.rs"]
mod native;
mod support;

use composition_compat::{ExportObject, ObjectRef, component_interface};
use fixture::Fixture;
use magumu_tui::components::tool_presenters::{
    self, ToolPresenterRegistryClient,
};
use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

#[tokio::test]
async fn bootstrap_attach_and_first_frame_share_one_tool_binding_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::with_bootstrap(true).await;
            let provider = fixture
                .app
                .provider(&fixture.binding_interface())
                .await
                .unwrap();
            assert!(provider.is_some());
            fixture.refresh().await;
            assert_eq!(
                fixture
                    .app
                    .provider(&fixture.binding_interface())
                    .await
                    .unwrap(),
                provider
            );
            fixture.shutdown().await;
        })
        .await;
}

#[tokio::test]
async fn lua_presenter_changes_only_ui_and_unload_restores_default_output() {
    tokio::task::LocalSet::new()
        .run_until(verify_lua_lifecycle())
        .await;
}
async fn verify_lua_lifecycle() {
    let fixture = Fixture::new().await;
    let component = fixture
        .mount_lua(
            "lua.tool-presenter",
            include_str!("fixtures/readable_presenter.lua"),
        )
        .await;
    fixture.run_task().await;

    let text = fixture.refresh().await;
    assert!(text.contains("READABLE_COUNT_42"), "{text}");
    assert!(
        !text.contains("RAW_ONLY"),
        "自定义摘要应替换JSON预览：{text}"
    );
    fixture.open_details().await;
    let detail = fixture.refresh().await;
    assert!(
        detail.contains("READABLE_DETAIL_42") && detail.contains("RAW_ONLY"),
        "详情必须保留完整原始结果：{detail}"
    );
    fixture.close_details().await;

    fixture.app.retire(component).await.unwrap();
    let text = fixture.refresh().await;
    assert!(!text.contains("READABLE_COUNT_42"));
    assert!(text.contains("RAW_ONLY"));
    fixture.assert_original_result().await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn forged_binding_is_rejected_and_broken_presenter_falls_back() {
    tokio::task::LocalSet::new()
        .run_until(verify_broken_presenter())
        .await;
}
async fn verify_broken_presenter() {
    let fixture = Fixture::new().await;
    fixture.run_task().await;
    // Lua夹具先尝试伪造绑定；必须拒绝它，随后真实绑定才能正常注册
    let component = fixture
        .mount_lua(
            "broken.presenter",
            include_str!("fixtures/broken_presenter.lua"),
        )
        .await;
    let text = fixture.refresh().await;
    assert!(
        text.contains("RAW_ONLY") && text.contains("展示回退"),
        "{text}"
    );
    fixture.assert_original_result().await;
    fixture.app.retire(component).await.unwrap();
    fixture.shutdown().await;
}

struct SlowPresenter {
    calls: Rc<Cell<usize>>,
}
#[component_interface(namespace = "ui", name = "tool_presenter", version = 2)]
impl SlowPresenter {
    pub async fn project(
        &self,
        _input: tool_presenters::Request,
    ) -> composition_compat::Result<magumu_tui::components::Document> {
        self.calls.set(self.calls.get() + 1);
        tokio::time::sleep(Duration::from_millis(150)).await;
        Ok(magumu_tui::components::Document::text("LATE_RESULT"))
    }
}
#[tokio::test]
async fn slow_presenter_is_negative_cached_and_late_output_is_not_committed() {
    tokio::task::LocalSet::new()
        .run_until(verify_slow_presenter())
        .await;
}
async fn verify_slow_presenter() {
    let fixture = Fixture::new().await;
    fixture.run_task().await;
    let scope = fixture.presenter_scope("test.slow-presenter").await;
    let calls = Rc::new(Cell::new(0));
    let handler = Rc::new(SlowPresenter {
        calls: calls.clone(),
    })
    .export(&fixture.app.executor(), scope.context())
    .unwrap();
    let registry = scope.require(tool_presenters::INTERFACE).await.unwrap();
    let registry =
        ToolPresenterRegistryClient::new(registry, scope.context()).unwrap();
    let tool = scope.require(&fixture.binding_interface()).await.unwrap();
    registry
        .register(
            magumu_tui::components::tool_presenters::Registration {
                tool: fixture.spec.name.clone(),
                generation: fixture.spec.generation,
            },
            composition_compat::Value::Object(tool),
            ObjectRef::new(handler).unwrap(),
        )
        .await
        .unwrap();

    let text = fixture.refresh().await;
    assert!(
        text.contains("RAW_ONLY") && text.contains("100ms"),
        "{text}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let text = fixture.refresh().await;
    assert!(!text.contains("LATE_RESULT"));
    assert_eq!(calls.get(), 1, "展示失败必须负缓存，不能每次刷新重试");
    fixture.assert_original_result().await;
    scope.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn late_native_replacement_keeps_code_without_replaying_tools() {
    tokio::task::LocalSet::new()
        .run_until(verify_native_replacement())
        .await;
}
async fn verify_native_replacement() {
    let fixture = Fixture::new().await;
    fixture.run_task().await;
    let binary = std::env::current_exe().unwrap();
    let original_binary = std::fs::read(&binary).unwrap();
    let directory = tempfile::tempdir().unwrap();

    for version in ["NATIVE_READABLE_V1", "NATIVE_READABLE_V2"] {
        let path =
            native::compile_presenter(directory.path(), &fixture.spec, version)
                .await;
        assert_eq!(
            original_binary,
            std::fs::read(&binary).unwrap(),
            "运行中的宿主不能被重编译"
        );
        verify_native_version(&fixture, &path, version).await;
    }
    fixture.shutdown().await;
}
async fn verify_native_version(fixture: &Fixture, path: &Path, version: &str) {
    // SAFETY: path位于本测试独占的TempDir，产物由本仓库ABI夹具刚编译生成；
    // 库句柄/对象持有代码租约，下方先关闭实例并释放对象后才尝试卸载。
    let library =
        unsafe { composition_native::NativeLibrary::open_versioned(path) }
            .unwrap();
    let scope = fixture.presenter_scope("late.native-presenter").await;
    let object = library
        .object(&fixture.app.executor(), scope.context())
        .unwrap();
    native::activate(fixture, &scope, &object).await.unwrap();
    assert_native_output(fixture, version).await;

    scope.close().await.unwrap();
    let check = fixture.presenter_scope("stale.display-check").await;
    assert!(native::activate(fixture, &check, &object).await.is_err());
    check.close().await.unwrap();
    assert!(library.clone().try_close().is_err(), "旧对象仍持有代码租约");
    drop(object);
    native::wait_for_instances_to_close(&library).await;
    assert!(library.try_close().is_ok());
}
async fn assert_native_output(fixture: &Fixture, version: &str) {
    let text = fixture.refresh().await;
    assert!(text.contains(version), "{text}");
    fixture.open_details().await;
    let detail = fixture.refresh().await;
    assert!(
        detail.contains(&format!("{version} DETAIL"))
            && detail.contains("RAW_ONLY"),
        "{detail}"
    );
    fixture.close_details().await;
    fixture.assert_original_result().await;
}
