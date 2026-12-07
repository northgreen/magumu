//! 临时文件/Git/回环 HTTP 与外置条件组件验证真实信号及受限工具能力
use super::*;
use crate::config::retrieval::ConditionBinding;
use composition_compat::ExportObject;
use knowledge::{Condition, ConditionChecker};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn file_repository_and_restricted_http_conditions_observe_real_signals() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        application.start().await.unwrap();
        // HEAD受管调用依赖中立审计服务，使用隔离的内存装配。
        magumu_model::network_audit::ensure(&application)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let checker = super::conditions::Conditions { application: application.clone(), root: root.path().into(),
            bindings: vec![ConditionBinding { checker: "http_status".into(), interface: "builtin".into(),
                tools: vec!["http.head".into()], http_origins: vec![origin.clone()],
                timeout_ms: 1000, interval_ms: 2000 }] };
        let file = Condition { checker: "file_exists".into(),
            arguments: BTreeMap::from([("path".into(), "artifact".into())]) };
        assert!(checker.check(file.clone(), CancellationToken::new()).await.unwrap().evidence.is_none());
        tokio::fs::write(root.path().join("artifact"), "current").await.unwrap();
        assert!(checker.check(file, CancellationToken::new()).await.unwrap().evidence.is_some());
        let outside = tempfile::tempdir().unwrap();
        tokio::fs::write(outside.path().join("secret"), "outside").await.unwrap();
        let denied = Condition { checker: "file_exists".into(), arguments: BTreeMap::from([
            ("path".into(), outside.path().join("secret").to_str().unwrap().into())]) };
        assert_eq!(checker.check(denied, CancellationToken::new()).await.unwrap_err(), knowledge::Error::Denied);
        let remote = Condition { checker: "http_status".into(), arguments: BTreeMap::from([
            ("url".into(), format!("{origin}/ready")), ("status".into(), "204".into())]) };
        let mut unauthorized = remote.clone();
        unauthorized.arguments.insert("url".into(), "http://unapproved.invalid/".into());
        assert_eq!(checker.check(unauthorized, CancellationToken::new()).await.unwrap_err(), knowledge::Error::Denied);
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).await.unwrap();
            assert!(std::str::from_utf8(&bytes[..n]).unwrap().starts_with("HEAD /ready "));
            socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        });
        assert!(checker.check(remote, CancellationToken::new()).await.unwrap().evidence.is_some());
        server.await.unwrap();
        application.shutdown().await.unwrap();
    }).await;
}
#[tokio::test]
async fn unknown_lua_condition_component_uses_typed_protocol_without_shell_capability()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            use composition_compat::{Definition, Loader};
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let mut contract = knowledge::ConditionService::contract();
            contract.interface.name = "fixture_condition".into();
            let interface = contract.interface.key();
            app.interfaces().declare_contract(contract).unwrap();
            let script = format!(
                r#"return function(ctx)
          local checker = ctx:object(ctx:describe('{interface}'), {{
            check=function(args)
              assert(args[1].checker == 'release')
              assert(args[1].arguments.marker == 'external-ready')
              local observation=ctx:record('knowledge.condition_observation/v1', {{
                evidence=ctx:variant('Option', 'some', '真实Lua组件观察到显式marker'),
                next_check_ms=ctx:integer('1800000000000', false)
              }})
              return ctx:variant('Result', 'ok', observation)
            end
          }})
          ctx:provide('{interface}', function() return checker end)
        end"#
            );
            let mut loader = Loader::new(app.executor(), app.interfaces());
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let definition = loader
                .load(Definition {
                    name: "late-condition".into(),
                    backend: "lua".into(),
                    source: script,
                    inject: vec![],
                    provide: vec![interface.clone()],
                })
                .unwrap();
            let id = app
                .mount(definition, composition_core::View::default())
                .await
                .unwrap();
            let checker = super::conditions::Conditions {
                application: app.clone(),
                root: root.path().into(),
                bindings: vec![ConditionBinding {
                    checker: "release".into(),
                    interface,
                    tools: vec![],
                    http_origins: vec![],
                    timeout_ms: 1000,
                    interval_ms: 1000,
                }],
            };
            let result = checker
                .check(
                    Condition {
                        checker: "release".into(),
                        arguments: BTreeMap::from([("marker".into(), "external-ready".into())]),
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(result.evidence.unwrap().contains("真实Lua"));
            app.retire(id).await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
