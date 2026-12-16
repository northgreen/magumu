//! 通过真实组件取消能力验证来源命令回收，HTTP尚未发送。
#![cfg(target_os = "linux")]
use super::*;
use crate::{Application, components, discovery, knowledge::semantic};
use composition_compat::{ExportObject, ObjectRef};
use std::{fs, io, num::NonZeroU32, os::fd::AsRawFd};
use tokio::net::TcpListener;

#[tokio::test]
async fn credentials_semantic_and_discovery_cancel_reap_before_return() {
    tokio::task::LocalSet::new().run_until(async {
        for semantic_edge in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let marker = root.path().join("pid");
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let source = CredentialSource::Command(CredentialCommand {
                argv: vec!["python3".into(), "-c".into(),
                    concat!(
                        "import os,pathlib,sys,time; marker=pathlib.Path(sys.argv[1]); ",
                        "pending=marker.with_suffix('.tmp'); pending.write_text(str(os.getpid())); ",
                        "pending.replace(marker); time.sleep(30)",
                    ).into(),
                    marker.to_string_lossy().into_owned()],
                timeout_ms: 3000,
            });
            let provider: crate::ProviderConfig = serde_json::from_value(serde_json::json!({
                "name":"cancel", "adapter":components::adapter::OPENAI,
                "endpoint":format!("http://{address}/chat"), "api_key":source,
                "discovery":{"endpoint":format!("http://{address}/models")},
                "models":[{"name":"local","model":"local","context_length":8192}]
            })).unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            let models = components::providers::install(&app, std::slice::from_ref(&provider)).await.unwrap();
            app.install::<semantic::SemanticProvider>(semantic::SemanticProviderInputs {
                application: app.clone(), providers: vec![provider.clone()],
            }).await.unwrap();
            let stop = CancellationToken::new();
            let stopped = stop.clone();
            let work = tokio::task::spawn_local({
                let app = app.clone();
                async move {
                    if !semantic_edge {
                        return discovery::refresh(&app, &provider, stop).await.map(|_| ());
                    }
                    let interface = semantic::SemanticProvider::contract().interface.key();
                    let scope = app.scope("credentials.cancel", vec![interface.clone()]).await.unwrap();
                    let client = semantic::SemanticProviderClient::new(
                        scope.require(&interface).await.unwrap(), scope.context(),
                    ).unwrap();
                    let (control, guard) = components::control::export(&app.executor(), scope.context(), &stop).unwrap();
                    let result = client.embed(semantic::EmbedRequest {
                        provider: provider.name, endpoint:format!("http://{address}/embedding"),
                        model:"embedding".into(), dimensions:2, generation:1, text:"query".into(),
                    }, ObjectRef::new(control).unwrap()).await.unwrap().map(|_| ());
                    drop(guard);
                    scope.close().await.unwrap();
                    result
                }
            });
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !marker.exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }).await.unwrap();
            let pid = fs::read_to_string(&marker).unwrap().parse::<NonZeroU32>().unwrap();
            let process = fs::File::open(format!("/proc/{pid}")).unwrap();
            let stat = format!("/proc/self/fd/{}/stat", process.as_raw_fd());
            assert!(fs::read_to_string(&stat).unwrap().starts_with(&format!("{pid} (")));
            stopped.cancel();
            let result = tokio::time::timeout(std::time::Duration::from_secs(2), work).await.unwrap().unwrap();
            assert_eq!(result, Err(Error::Cancelled));
            let error = fs::read_to_string(&stat).expect_err("credential command still present after cancellation returned");
            assert!(
                error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(nix::libc::ESRCH),
                "unexpected proc stat error for credential command {pid}: {error}",
            );
            assert!(tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept()).await.is_err());
            drop(models);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    }).await;
}
