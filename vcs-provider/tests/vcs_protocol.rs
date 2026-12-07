use composition_compat::{ComponentValue, ExportObject, Shape};
use composition_host::Application;
use magumu_tools_provider::vcs;
use std::collections::BTreeMap;

#[test]
fn portable_contracts_separate_read_and_write_without_host_objects() {
    let directory = vcs::Directory::contract();
    let read = vcs::Repository::contract();
    let write = vcs::WritableRepository::contract();
    if let Some(path) = std::env::var_os("MAGUMU_VCS_API_EVIDENCE") {
        let mut inputs = BTreeMap::new();
        let shape =
            magumu_vcs_provider::ProcessProviderInputs::shape(&mut inputs);
        let artifact = serde_json::json!({
            "contracts": [directory.clone(), read.clone(), write.clone(),
                vcs::WritableDirectory::contract(), vcs::control::Probe::contract()],
            "module_component": "magumu_vcs_provider::ProcessProvider",
            "module_inputs": {"shape": shape, "types": inputs},
        });
        std::fs::write(path, serde_json::to_vec_pretty(&artifact).unwrap())
            .unwrap();
    }
    assert_eq!(directory.interface.key(), vcs::DIRECTORY);
    assert!(read.methods.contains_key("status"));
    assert!(read.methods.contains_key("list"));
    assert!(!read.methods.contains_key("commit"));
    assert!(!read.methods.contains_key("create"));
    assert!(!read.methods.contains_key("retire"));
    for method in ["create", "commit", "retire"] {
        assert!(write.methods.contains_key(method));
    }
    assert!(
        directory.methods["open"]
            .arguments
            .iter()
            .all(|shape| !matches!(shape, Shape::Object(_)))
    );
    let status = vcs::Status {
        root: std::path::PathBuf::from("/tmp/repo space").into(),
        kind: vcs::Kind::Jujutsu,
        commit: Some("0123456789abcdef".into()),
        change: Some("abcdefghijklmnop".into()),
        dirty: true,
    };
    let decoded =
        vcs::Status::from_value(status.clone().into_value().unwrap()).unwrap();
    assert_eq!(decoded, status);
    let failure = vcs::Failure::Process {
        program: "git".into(),
        code: Some(42),
        stderr: "failed\n".into(),
    };
    assert_eq!(
        vcs::Failure::from_value(failure.clone().into_value().unwrap())
            .unwrap(),
        failure
    );
}

#[tokio::test]
async fn readonly_core_scope_cannot_discover_writer_and_handles_retire_cleanly()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            magumu_vcs_provider::install_backend(
                &application,
                std::rc::Rc::new(magumu_vcs_provider::ProcessBackend::default()),
            )
            .await
            .unwrap();
            let scope = application
                .scope("vcs.readonly", vec![vcs::DIRECTORY.into()])
                .await
                .unwrap();
            assert!(scope.require(vcs::WRITABLE_DIRECTORY).await.is_err());
            let directory = vcs::DirectoryClient::new(
                scope.require(vcs::DIRECTORY).await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let temp = tempfile::tempdir().unwrap();
            assert!(
                directory
                    .open(temp.path().to_owned().into())
                    .await
                    .unwrap()
                    .unwrap()
                    .is_none()
            );
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
