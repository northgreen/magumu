#![cfg(target_os = "linux")]
use composition_compat::{ComponentValue, ExportObject};
use composition_host::Application;
use composition_native::NativeLibrary;
use magumu_tools_provider::vcs;
#[path = "fixtures/client.rs"]
mod client;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn build_module() -> PathBuf {
    let temp = tempfile::tempdir().unwrap();
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let workspace = packages.parent().unwrap();
    let executable = std::env::current_exe().unwrap();
    let profile = executable.parent().unwrap().parent().unwrap();
    let target = profile.parent().unwrap();
    assert!(target.join("debug").is_dir());
    std::fs::copy(workspace.join("Cargo.lock"), temp.path().join("Cargo.lock"))
        .unwrap();
    std::fs::write(
        temp.path().join("Cargo.toml"),
        format!(
            "[package]\nname='magumu_vcs_ffi_fixture'\nversion='0.0.0'\nedition='2024'\n\
         [lib]\ncrate-type=['cdylib']\npath='lib.rs'\n\
         [workspace]\n\
          [dependencies]\nmagumu_vcs_provider={{path={:?}}}\ncomposition_native={{path={:?}}}\n",
            packages.join("vcs-provider"),
            packages.join("compat-native"),
        ),
    )
    .unwrap();
    std::fs::write(
        temp.path().join("lib.rs"),
        "fn module() -> composition_native::sdk::Module {\n\
         composition_native::sdk::Module::from_component::<\n\
          magumu_vcs_provider::ProcessProvider>()\n}\n\
          composition_native::export_async_module!(module);\n",
    )
    .unwrap();
    let output = Command::new("cargo")
        .args(["build", "--offline", "--quiet", "--manifest-path"])
        .arg(temp.path().join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_BUILD_JOBS", "1")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target.join("debug/libmagumu_vcs_ffi_fixture.so")
}

#[tokio::test]
async fn same_process_provider_runs_through_real_c_abi_with_repository_objects()
{
    let module = build_module();
    tokio::task::LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(30),
            async {
                let application = Application::new();
                application.start().await.unwrap();
                // SAFETY: The fixture was compiled above from this worktree's own source.
                let library = unsafe { NativeLibrary::open_versioned(&module) }.unwrap();
                let factory = library.clone();
                application
                    .provide(library.contract().clone(), move |owner, executor| {
                        let library = factory.clone();
                        Box::pin(async move { library.object(&executor, owner) })
                    })
                    .await
                    .unwrap();
                let interface =
                    composition_compat::portable::factory::ComponentModule::interface_id().key();
                let scope = application
                    .scope_root("vcs.native.prepare", vec![interface.clone()])
                    .await
                    .unwrap();
                let factory = scope.require(&interface).await.unwrap();
                let inputs = magumu_vcs_provider::ProcessProviderInputs {}
                    .into_value()
                    .unwrap();
                let prepared = application
                    .prepare_component_module(factory, scope.context(), inputs)
                    .await
                    .unwrap();
                assert!(prepared.dependencies().is_empty());
                assert_eq!(prepared.contracts().len(), 2);
                let installed = application.install_prepared(prepared).await.unwrap();
                scope.close().await.unwrap();
                let environment = tempfile::tempdir().unwrap();
                let root = tempfile::tempdir_in(environment.path()).unwrap();
                let output = Command::new("git")
                    .arg("init")
                    .current_dir(root.path())
                    .output()
                    .unwrap();
                assert!(output.status.success());
                let status = client::Client::new(application.clone())
                    .status(root.path())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(status.kind, vcs::Kind::Git);
                assert_eq!(status.commit, None);
                std::fs::write(root.path().join("file"), "native commit").unwrap();
                for (key, value) in [
                    ("user.name", "VCS Test"),
                    ("user.email", "test@example.invalid"),
                ] {
                    assert!(
                        Command::new("git")
                            .args(["config", key, value])
                            .current_dir(root.path())
                            .status()
                            .unwrap()
                            .success()
                    );
                }
                let writer = application
                    .scope("vcs.native.writer", vec![vcs::WRITABLE_DIRECTORY.into()])
                    .await
                    .unwrap();
                let directory = vcs::WritableDirectoryClient::new(
                    writer.require(vcs::WRITABLE_DIRECTORY).await.unwrap(),
                    writer.context(),
                )
                .unwrap();
                let repository = directory
                    .open(root.path().to_owned().into())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let repository =
                    vcs::WritableRepositoryClient::new(repository.object, writer.context())
                        .unwrap();
                let cancel = tokio_util::sync::CancellationToken::new();
                let (control, guard) =
                    client::export(&application, writer.context(), &cancel).unwrap();
                let probe = composition_compat::portable::ServiceRef::new(control.into()).unwrap();
                let status = repository
                    .commit("native baseline".into(), probe.clone())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(status.commit.is_some());
                assert!(!status.dirty);
                cancel.cancel();
                assert_eq!(
                    repository
                        .commit("cancelled commit".into(), probe)
                        .await
                        .unwrap(),
                    Err(vcs::Failure::Cancelled)
                );
                drop(guard);
                writer.close().await.unwrap();
                let cancel = tokio_util::sync::CancellationToken::new();
                let client = client::Client::new(application.clone());
                let destination = root.path().parent().unwrap().join(format!(
                    "native-child-{}",
                    root.path().file_name().unwrap().to_string_lossy()
                ));
                let workspace = client
                    .create(root.path(), &destination, &cancel)
                    .await
                    .unwrap();
                assert_eq!(
                    client.list(root.path()).await.unwrap(),
                    vec![workspace.clone()]
                );
                std::fs::write(destination.join("file"), "preserve dirty").unwrap();
                assert!(
                    client
                        .retire(root.path(), workspace.clone(), &cancel)
                        .await
                        .is_err()
                );
                assert_eq!(
                    std::fs::read_to_string(destination.join("file")).unwrap(),
                    "preserve dirty"
                );
                assert!(
                    Command::new("git")
                        .args(["restore", "file"])
                        .current_dir(&destination)
                        .status()
                        .unwrap()
                        .success()
                );
                client
                    .retire(root.path(), workspace, &cancel)
                    .await
                    .unwrap();
                assert!(!destination.exists());
                application.retire(installed.component).await.unwrap();
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
            },
        ))
        .await
        .unwrap();
}
