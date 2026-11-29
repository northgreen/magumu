use composition_compat::ExportObject;
use magumu_agent::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use std::{collections::BTreeMap, rc::Rc};
// 计数器为进程级原子；本测试二进制中的桌面验收串行，避免互相污染证据
pub static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct Fixture {
    pub app: Application,
    pub client: Client,
    pub desktop: DesktopSession,
}
impl Fixture {
    pub async fn mount() -> Self {
        let app = Application::new();
        let models = BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
        let client = start_in_application(
            app.clone(),
            Config::demo(),
            models,
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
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
        app.install_in::<OfficialCatalog>(&desktop.owner_context(), OfficialCatalogInputs {})
            .await
            .unwrap();
        Self {
            app,
            client,
            desktop,
        }
    }
    pub async fn history(&self) {
        let dir = tempfile::tempdir().unwrap();
        let id = self
            .client
            .command(Command::CreateAgent {
                name: "theme".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: dir.path().into(),
            })
            .await
            .unwrap();
        let mut snapshot = self.client.snapshot().await.unwrap();
        let session = snapshot.agents[&id].session;
        snapshot.sessions.get_mut(&session).unwrap().messages = vec![Message::text(
            "assistant",
            "# THEME_HEADING\n\n```rust\nfn main() { let value = 42; }\n```\n",
        )];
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

#[derive(composition_host::Component)]
#[component(
    contracts=vec![magumu_tui::components::theme_catalog::ThemeCatalog::contract()],
    exports=export_catalog
)]
struct OfficialCatalog {}

fn export_catalog(
    _instance: Rc<OfficialCatalog>,
    owner: composition_compat::GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    use magumu_tui::components::theme_catalog::ThemeCatalog;
    let catalog = Rc::new(ThemeCatalog::new(Rc::new(magumu_theme_module::theme)));
    Ok(vec![catalog.export(&executor, owner)?])
}
pub fn positions(cells: &Buffer, label: &str) -> Vec<(u16, u16)> {
    let mut positions = vec![];
    for y in 0..cells.area.height {
        for x in 0..cells.area.width {
            if label.chars().enumerate().all(|(index, ch)| {
                x + (index as u16) < cells.area.width
                    && cells[(x + index as u16, y)].symbol() == ch.to_string()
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
