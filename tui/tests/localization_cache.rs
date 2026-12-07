//! 长历史经真实Desktop准备链切换语言，观察解析与高亮计数。
use composition_host::Application;
use magumu_i18n::Locale;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
    localization::{CONTROL, LocaleControlClient},
    scene::statistics,
};
use std::{collections::BTreeMap, rc::Rc, time::Instant};

#[tokio::test]
async fn language_switch_preserves_long_history_projection_and_highlighting() {
    tokio::task::LocalSet::new()
        .run_until(check_long_history())
        .await;
}

async fn check_long_history() {
    let temporary = tempfile::tempdir().unwrap();
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "locale-cache".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: temporary.path().into(),
        })
        .await
        .unwrap();
    // 合同测试显式装配语法实现；正式宿主通过官方外置模块提供同一接口。
    app.install::<magumu_syntax_engine::Syntax>(
        magumu_syntax_engine::SyntaxInputs {},
    )
    .await
    .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut snapshot = client.snapshot().await.unwrap();
    let session = snapshot.agents[&agent].session;
    snapshot.sessions.get_mut(&session).unwrap().messages = (0..40)
        .map(|index| {
            Message::text(
                "assistant",
                format!(
                    "# 历史 {index}\n```rust\n{}\n```\n",
                    "fn example() { let value = 42; } // 中文\n".repeat(300),
                ),
            )
        })
        .collect();
    desktop
        .dispatch(InputAction::Snapshot(Box::new(snapshot)))
        .await
        .unwrap();
    for _ in 0..2 {
        desktop
            .dispatch(InputAction::Prepare {
                width: 120,
                height: 35,
            })
            .await
            .unwrap();
    }
    let scope = app
        .scope_root("test.locale", vec![CONTROL.into()])
        .await
        .unwrap();
    let control = LocaleControlClient::new(
        scope.require(CONTROL).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let before = statistics::snapshot();
    assert!(before.markdown > 0);
    assert!(before.highlight > 0);
    let cache = desktop.cache_usage();
    let start = Instant::now();
    for language in [Locale::English, Locale::Chinese, Locale::English] {
        let status = control.status().await.unwrap().unwrap();
        control
            .select(status.revision, language)
            .await
            .unwrap()
            .unwrap();
        desktop
            .dispatch(InputAction::Prepare {
                width: 120,
                height: 35,
            })
            .await
            .unwrap();
    }
    let after = statistics::snapshot();
    assert_eq!(after.content, before.content, "正文投影必须复用");
    assert_eq!(after.markdown, before.markdown, "历史必须复用解析结果");
    assert_eq!(after.highlight, before.highlight, "代码必须复用高亮结果");
    assert_eq!(after.layout - before.layout, 3, "每次仅chrome几何更新");
    assert_eq!(desktop.cache_usage().history_blocks, cache.history_blocks);
    println!(
        "LOCALE_CACHE lines=12000 switches=3 elapsed_us={} content=0 \
         markdown=0 highlight=0 chrome_layouts={}",
        start.elapsed().as_micros(),
        after.layout - before.layout,
    );
    scope.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
