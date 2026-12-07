use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use std::{collections::BTreeMap, rc::Rc};
use unicode_width::UnicodeWidthChar;
// 计数器为进程级原子；本测试二进制中的桌面验收串行，避免互相污染证据
pub static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct Fixture {
    pub app: Application,
    pub client: Client,
    pub desktop: DesktopSession,
    agent: Id,
    _workspace: tempfile::TempDir,
}
impl Fixture {
    pub async fn mount() -> Self {
        let app = Application::new();
        let models = BTreeMap::from([(
            "demo".into(),
            Rc::new(DemoModel) as Rc<dyn Model>,
        )]);
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            models,
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        // 默认会话窗口在挂载时绑定已有agent，夹具先建立真实会话身份。
        let workspace = tempfile::tempdir().unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: "theme".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: workspace.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        app.install_in::<magumu_syntax_engine::Syntax>(
            &desktop.owner_context(),
            magumu_syntax_engine::SyntaxInputs {},
        )
        .await
        .unwrap();
        app.install_in::<magumu_theme_module::OfficialThemes>(
            &desktop.owner_context(),
            magumu_theme_module::OfficialThemesInputs {},
        )
        .await
        .unwrap();
        Self {
            app,
            client,
            desktop,
            agent,
            _workspace: workspace,
        }
    }
    pub async fn history(&self) {
        let mut snapshot = self.client.snapshot().await.unwrap();
        let session = snapshot.agents[&self.agent].session;
        snapshot.sessions.get_mut(&session).unwrap().messages = vec![
            Message::text(
                "assistant",
                "# THEME_HEADING\n\n```rust\nfn main() { let value = 42; }\n```\n",
            ),
        ];
        self.desktop
            .dispatch(InputAction::Snapshot(Box::new(snapshot)))
            .await
            .unwrap();
    }
    pub async fn frame(&self) -> Buffer {
        self.desktop
            .dispatch(InputAction::Prepare {
                width: 140,
                height: 55,
            })
            .await
            .unwrap();
        let mut terminal = Terminal::new(TestBackend::new(140, 55)).unwrap();
        terminal.draw(|frame| self.desktop.draw(frame)).unwrap();
        terminal.backend().buffer().clone()
    }
    pub async fn close(self) {
        assert!(self.client.snapshot().await.unwrap().runs.is_empty());
        self.desktop.close().await.unwrap();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}

pub fn positions(cells: &Buffer, label: &str) -> Vec<(u16, u16)> {
    let mut positions = vec![];
    for y in 0..cells.area.height {
        for x in 0..cells.area.width {
            let mut column = x;
            if label.chars().all(|ch| {
                let matches = column < cells.area.width
                    && cells[(column, y)].symbol() == ch.to_string();
                column = column.saturating_add(ch.width().unwrap_or(0) as u16);
                matches
            }) {
                positions.push((x, y));
            }
        }
    }
    positions
}
pub fn cell<'a>(cells: &'a Buffer, label: &str) -> &'a ratatui::buffer::Cell {
    let position = positions(cells, label)
        .into_iter()
        .next()
        .expect("单元格必须显示指定文本");
    &cells[position]
}
