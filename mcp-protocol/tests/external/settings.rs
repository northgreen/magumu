//! 纯拥有型配置；测试宿主只描述传输，实际 IO 由晚加载模块创建。
use magumu_mcp_protocol::{
    Connection, HttpSettings, Lifecycle, ServerSettings, Settings,
    StdioSettings,
};
use std::path::Path;

pub fn build(root: &Path, port: &str, oauth: serde_json::Value) -> Settings {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("mcp/tests/fixtures");
    let mut settings = Settings::default();
    for (name, marker) in [("local", "marker"), ("model", "model")] {
        settings.servers.insert(
            name.into(),
            ServerSettings {
                enabled: false,
                oauth: None,
                connection: Connection::Stdio(StdioSettings {
                    command: "python3".into(),
                    args: vec![
                        "-B".into(),
                        fixture.join("server.py").display().to_string(),
                        root.join(marker).display().to_string(),
                    ],
                    directory: root.into(),
                    environment: Default::default(),
                    lifecycle: Lifecycle::Initialize,
                    startup_ms: 3000,
                }),
            },
        );
    }
    settings.servers.insert(
        "image".into(),
        ServerSettings {
            enabled: false,
            oauth: None,
            connection: Connection::Stdio(StdioSettings {
                command: "python3".into(),
                args: vec![
                    "-B".into(),
                    fixture.join("evidence_server.py").display().to_string(),
                    root.display().to_string(),
                    "image".into(),
                ],
                directory: root.into(),
                environment: Default::default(),
                lifecycle: Lifecycle::Initialize,
                startup_ms: 3000,
            }),
        },
    );
    settings.servers.insert(
        "http".into(),
        ServerSettings {
            enabled: false,
            oauth: None,
            connection: Connection::StreamableHttp(HttpSettings {
                endpoint: format!("http://127.0.0.1:{port}/mcp"),
                allow_private: true,
                bearer_env: Some("USER".into()),
                lifecycle: Lifecycle::Initialize,
                startup_ms: 3000,
            }),
        },
    );
    settings
        .servers
        .insert("oauth".into(), serde_json::from_value(oauth).unwrap());
    settings
}
