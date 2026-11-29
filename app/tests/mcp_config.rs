//! MCP配置段来自组件Schema，目录编译和正式Reader使用同一声明。
use magumu::configuration::{self, Catalog};
use magumu_agent::Application;
use serde_json::json;

#[tokio::test]
async fn schema_and_reader_agree_on_disabled_strict_server_settings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let catalog = Catalog::builtin().unwrap();
            let definition = catalog.definition("mcp").unwrap().compile().unwrap();
            let value = json!({"servers": {"sample": {"connection": {
                "transport": "stdio", "settings": {
                "command": "must-not-start", "directory": "/tmp",
                "args": ["literal;touch /tmp/must-not-exist"],
                "environment": {"TOKEN": "MAGUMU_TEST_MISSING_MCP_TOKEN"}
            }}}}});
            definition.validate(&value).unwrap();
            let mut source = serde_json::to_value(magumu_agent::Config::demo()).unwrap();
            source["mcp"] = value.clone();
            let reader = configuration::install(&app, &source).await.unwrap();
            let settings = reader.mcp().await.unwrap();
            assert!(!settings.servers["sample"].enabled);
            let magumu_mcp::Connection::Stdio(stdio) = &settings.servers["sample"].connection
            else {
                panic!()
            };
            assert_eq!(stdio.args[0], "literal;touch /tmp/must-not-exist");
            let mut invalid = value;
            invalid["servers"]["sample"]["unknown"] = json!(true);
            assert!(definition.validate(&invalid).is_err());
            let compiled = catalog.compile().unwrap();
            let mut document = serde_json::to_value(magumu_agent::Config::demo()).unwrap();
            document["mcp"] = invalid;
            assert!(compiled.validate(&document).is_err());
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
