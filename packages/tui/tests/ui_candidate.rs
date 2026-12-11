//! 真Lua候选初始化及Runtime cutover；不调用网络模型，不使用用户数据库
mod support;
use composition_compat::{Definition, Loader};
use composition_core::{DiscoveryChange, RealmId, View};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc};

const SERVICE: &str = "test.ui_candidate/v1";

struct Harness {
    app: Application,
    client: Client,
    desktop: DesktopSession,
    loader: Loader,
}
impl Harness {
    async fn new() -> Self {
        let app = Application::new();
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        client
            .command(Command::CreateAgent {
                name: "候选隔离".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: directory.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        desktop
            .dispatch(InputAction::Paste("权威用户草稿".into()))
            .await
            .unwrap();
        app.interfaces().declare(SERVICE).unwrap();
        let mut loader = Loader::new(app.executor(), app.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        let harness = Self {
            app,
            client,
            desktop,
            loader,
        };
        harness
            .mount(
                r#"return function(ctx)
            local p = protocol(ctx)
            local buffer = ctx:require('ui.desktop/v4')
                :attach('candidate.panel', 'OLD TITLE')
            buffer:edit(buffer:revision(), 'OLD DRAFT')
            local window = buffer:window(false)
            local visual = ctx:require('ui.desktop/v4')
                :attach('candidate.surface', 'OLD SURFACE')
            p.call(visual:surface(), 'ui.surface/v2', 'commit', {{
                revision=0,edits={
                    {op='Put',node={id=1,geometry={},
                        content={kind='Text',runs={{text='OLD VISIBLE SURFACE'}}}}},
                    {op='Root',id=1}
                }
            }})
            visual:open(false)
            window:focus()
            p.call(window, 'ui.window/v4', 'set_viewport', {{
                cursor=3,scroll=2,horizontal=4,follow=false
            }})
            ctx:provide('test.ui_candidate/v1', function() return buffer end)
        end"#,
                View::default(),
            )
            .await
            .unwrap();
        harness
    }
    async fn mount(
        &self,
        source: &str,
        view: View,
    ) -> composition_compat::Result<composition_core::FiberId> {
        self.app
            .mount(
                self.loader.load(Definition {
                    name: "isolated-ui".into(),
                    backend: "lua".into(),
                    source: support::lua(source),
                    inject: vec!["ui.desktop/v4".into()],
                    provide: vec![SERVICE.into()],
                })?,
                view,
            )
            .await
    }
    async fn staging(&self) -> (View, composition_core::BindingId) {
        let old = self.app.provider(SERVICE).await.unwrap().unwrap();
        let key = self.app.interfaces().service_key(SERVICE).unwrap();
        let view = View::default()
            .isolate_service(key, RealmId::new())
            .stage_publication(vec![old]);
        (view, old)
    }
    async fn commit(
        &self,
        view: View,
        old: composition_core::BindingId,
    ) -> composition_core::Result<()> {
        let key = self.app.interfaces().service_key(SERVICE).unwrap();
        let candidate = self.app.runtime().provider(key, view).await?.unwrap();
        let revision = self.app.runtime().discovery_revision().await?;
        self.app
            .runtime()
            .cutover(
                revision,
                vec![DiscoveryChange {
                    key,
                    expected: Some(old),
                    candidate,
                    view: View::default(),
                }],
            )
            .await?;
        Ok(())
    }
    async fn close(self) {
        assert!(self.client.snapshot().await.unwrap().runs.is_empty());
        self.desktop.close().await.unwrap();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}
fn candidate(fail: bool) -> String {
    format!(
        r#"return function(ctx)
        local p = protocol(ctx)
         local buffer = ctx:require('ui.desktop/v4')
             :attach('candidate.panel', 'NEW TITLE')
        buffer:update(buffer:revision(), 'CANDIDATE UPDATE')
        buffer:edit(buffer:revision(), 'CANDIDATE EDIT')
         local again = ctx:require('ui.desktop/v4')
             :attach('candidate.panel', 'NEW TITLE')
        assert(again:text() == 'CANDIDATE EDIT')
        local surface = buffer:surface()
        p.call(surface, 'ui.surface/v2', 'commit', {{{{
            revision = 0,
            edits = {{
                {{op = 'Put', node = {{id = 1, geometry = {{}},
                    content = {{kind = 'Text', runs = {{{{text = 'CANDIDATE SURFACE'}}}}}}}}}},
                {{op = 'Root', id = 1}}
            }}
        }}}})
        assert(buffer:text() == 'CANDIDATE SURFACE')
         local visual = ctx:require('ui.desktop/v4')
             :attach('candidate.surface', 'NEW SURFACE')
        p.call(visual:surface(), 'ui.surface/v2', 'commit', {{{{
            revision=0,edits={{
                {{op='Put',node={{id=1,geometry={{}},
                    content={{kind='Text',runs={{{{text='NEW VISIBLE SURFACE'}}}}}}}}}},
                {{op='Root',id=1}}
            }}
        }}}})
        buffer:open(false)
        buffer:open(true)
        {ending}
    end"#,
        ending = if fail {
            "error('CANDIDATE INIT FAILURE')"
        } else {
            "ctx:provide('test.ui_candidate/v1', function() return buffer end)"
        }
    )
}
fn stable(
    snapshot: &magumu_tui::components::DesktopSnapshot,
) -> serde_json::Value {
    serde_json::json!({
        "buffers": snapshot.buffers,
        "windows": snapshot.windows,
        "tabs": snapshot.tabs,
        "focused": snapshot.focused,
    })
}
async fn visible(desktop: &DesktopSession) -> String {
    desktop
        .dispatch(InputAction::Prepare {
            width: 180,
            height: 40,
        })
        .await
        .unwrap();
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(180, 40))
            .unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[tokio::test]
async fn surface_cells_are_prepared_only_from_the_published_ui() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let h = Harness::new().await;
            assert!(visible(&h.desktop).await.contains("OLD VISIBLE SURFACE"));
            let (view, old) = h.staging().await;
            let source = candidate(false).replace("buffer:open(true)", "");
            h.mount(&source, view.clone()).await.unwrap();
            let pending = visible(&h.desktop).await;
            assert!(pending.contains("OLD VISIBLE SURFACE"));
            assert!(!pending.contains("NEW VISIBLE SURFACE"));
            h.commit(view, old).await.unwrap();
            let published = visible(&h.desktop).await;
            assert!(published.contains("NEW VISIBLE SURFACE"));
            assert!(!published.contains("OLD VISIBLE SURFACE"));
            h.close().await;
        })
        .await;
}

#[tokio::test]
async fn failed_lua_candidate_never_changes_live_text_draft_viewport_or_windows()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let h = Harness::new().await;
            let before = h.desktop.inspect().await.unwrap();
            assert!(before.windows.iter().any(|window| {
                window.scroll == 2 && window.horizontal == 4 && !window.follow
            }));
            let (view, old) = h.staging().await;
            let publication = view.publication().unwrap();
            let error = h.mount(&candidate(true), view).await.unwrap_err();
            assert!(
                error.to_string().contains("CANDIDATE INIT FAILURE"),
                "{error}"
            );
            assert!(!publication.has_shared_effects());
            assert_eq!(h.app.provider(SERVICE).await.unwrap(), Some(old));
            assert_eq!(
                stable(&before),
                stable(&h.desktop.inspect().await.unwrap())
            );
            h.close().await;
        })
        .await;
}
#[tokio::test]
async fn successful_lua_candidate_is_invisible_until_cutover_and_keeps_old_identities()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let h = Harness::new().await;
            let reader = h
                .app
                .scope("old-ui-reader", vec![SERVICE.into()])
                .await
                .unwrap();
            let composition_compat::Value::Object(old_buffer) = reader
                .context()
                .call(SERVICE, composition_compat::Value::Null)
                .await
                .unwrap()
            else {
                panic!("服务应返回原Buffer对象");
            };
            let before = h.desktop.inspect().await.unwrap();
            let panel = before
                .buffers
                .iter()
                .find(|buffer| buffer.title == "OLD TITLE")
                .unwrap()
                .id;
            let (view, old) = h.staging().await;
            h.mount(&candidate(false), view.clone()).await.unwrap();
            assert_eq!(
                stable(&before),
                stable(&h.desktop.inspect().await.unwrap())
            );
            assert!(matches!(
                reader.call(&old_buffer, "text", vec![]).await.unwrap(),
                composition_compat::Value::String(text) if text == "OLD DRAFT"
            ));
            reader.close().await.unwrap();
            h.commit(view, old).await.unwrap();
            let observer =
                h.app.scope("retired-ui-observer", vec![]).await.unwrap();
            assert!(matches!(
                observer.call(&old_buffer, "revision", vec![]).await,
                Err(composition_compat::Error::Core(
                    composition_core::Error::StaleActivation
                ))
            ));
            observer.close().await.unwrap();
            let after = h.desktop.inspect().await.unwrap();
            let new = after
                .buffers
                .iter()
                .find(|buffer| buffer.id == panel)
                .unwrap();
            assert_eq!(new.text, "CANDIDATE SURFACE");
            assert_eq!(new.title, "NEW TITLE");
            let old_surface = before
                .buffers
                .iter()
                .find(|buffer| buffer.title == "OLD SURFACE")
                .unwrap();
            let new_surface = after
                .buffers
                .iter()
                .find(|buffer| buffer.id == old_surface.id)
                .unwrap();
            assert_eq!(new_surface.text, "NEW VISIBLE SURFACE");
            assert!(
                after
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text == "权威用户草稿")
            );
            for previous in &before.windows {
                assert!(
                    after.windows.iter().any(|window| window.id == previous.id
                        && window.buffer == previous.buffer)
                );
            }
            let revision = new.revision;
            h.app.runtime().request_dispose(old.fiber).unwrap();
            // 屏障已打开，旧undo不能把新内容标成offline或删除新窗口。
            let after_cleanup = h.desktop.inspect().await.unwrap();
            let new = after_cleanup
                .buffers
                .iter()
                .find(|buffer| buffer.id == panel)
                .unwrap();
            assert!(!new.offline);
            assert_eq!(new.revision, revision);
            h.close().await;
        })
        .await;
}
#[tokio::test]
async fn user_edit_during_lua_preparation_rejects_cutover_and_preserves_old_provider()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let h = Harness::new().await;
            let (view, old) = h.staging().await;
            let candidate_id =
                h.mount(&candidate(false), view.clone()).await.unwrap();
            h.desktop
                .dispatch(InputAction::Paste(" USER EDIT".into()))
                .await
                .unwrap();
            let edited = h.desktop.inspect().await.unwrap();
            let error = h.commit(view, old).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    composition_core::Error::RevisionConflict { .. }
                        | composition_core::Error::TargetChanged
                ),
                "{error}"
            );
            assert_eq!(h.app.provider(SERVICE).await.unwrap(), Some(old));
            h.app.retire(candidate_id).await.unwrap();
            assert_eq!(
                stable(&edited),
                stable(&h.desktop.inspect().await.unwrap())
            );
            assert!(
                edited
                    .buffers
                    .iter()
                    .any(|buffer| buffer.text.contains("USER EDIT"))
            );
            h.close().await;
        })
        .await;
}
