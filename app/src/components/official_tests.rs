//! 同源正式工厂经一次摘要冻结后复用；候选、重载和失败回收仍受检。
use super::*;
use composition_compat::portable::assembly::PortableAssembly;
use magumu::distribution::{Installation, ModuleArtifact};
use sha2::{Digest, Sha256};

use crate::components::native_fixture as fixture;

#[test]
fn one_frozen_open_reuses_code_and_rejects_changed_source_and_candidate() {
    let mut fixture = fixture::Fixture::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dependency = format!(
        "composition_dual_components={{path={:?}}}",
        root.join("dual-components"),
    );
    let source = include_str!("../../../dual-components-module/src/lib.rs");
    let (library, _) =
        fixture.build_with_dependencies("official_reuse", source, &dependency);
    let artifact = artifact(&library);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(reuse(artifact)));
}

fn artifact(library: &Path) -> ModuleArtifact {
    let root = library.parent().unwrap();
    let executable = root.join("host");
    std::fs::write(&executable, "fixed test host").unwrap();
    let bytes = std::fs::read(library).unwrap();
    let filename =
        format!("modules/{}", library.file_name().unwrap().to_str().unwrap(),);
    std::fs::create_dir(root.join("modules")).unwrap();
    std::fs::copy(library, root.join(&filename)).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        library.metadata().unwrap().permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    let document = serde_json::json!({
        "format": 1,
        "files": {
            (filename.clone()): {
                "sha256": format!("{:x}", Sha256::digest(&bytes)),
                "size": bytes.len(),
                "mode": mode,
            },
        },
        "modules": [{
            "name": "fixture",
            "role": "test",
            "path": filename,
            "interface": {
                "namespace": "composition",
                "name": "component_module",
                "major": 1,
            },
        }],
    });
    std::fs::write(
        root.join("release-manifest.json"),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    Installation::from_executable(executable)
        .unwrap()
        .module("fixture")
        .unwrap()
}

async fn reuse(artifact: ModuleArtifact) {
    use composition_dual_components::{
        Deployment, DeploymentInputs, EchoInputs, GreeterInputs,
    };
    let app = Application::new();
    app.start().await.unwrap();
    let authority = composition_host::graph::GraphAuthority::new(app.clone());
    let inputs = Deployment::prepare_portable(DeploymentInputs {
        greeter: GreeterInputs {
            prefix: "frozen:".into(),
        },
        echo: EchoInputs {
            greeter_name: "greeter".into(),
            suffix: "!".into(),
            fail_initialize: false,
            fail_cleanup: false,
            with_child: true,
        },
    })
    .unwrap()
    .inputs()
    .clone();
    // SAFETY: 唯一测试模块引用正式业务 crate，仍通过摘要与完整工厂协议。
    let (definition, library) =
        unsafe { artifact.open_definition(&app, inputs.clone()).await }
            .unwrap();
    let image = library.image_path().unwrap().to_owned();
    let config = official_config(
        "reuse-fixture",
        artifact.path().into(),
        ComponentTarget::Assembly {
            definition: Box::new(definition.clone()),
            inputs,
            ui: false,
        },
    );
    let prepared = loading::prepare(
        &app,
        &authority,
        config.clone(),
        None,
        vec![],
        &[],
        loading::CodeSource {
            expected: Some(artifact.sha256()),
            opened: Some(Opened {
                artifact: artifact.clone(),
                library: library.clone(),
            }),
        },
    )
    .await
    .unwrap();
    // 新开一次库将获得另一私有映像；相同路径证明准备没有第二次物理 open。
    assert_eq!(
        prepared.library.as_ref().unwrap().image_path(),
        Some(image.as_path())
    );
    assert!(library.live_instances() > 0);
    drop(prepared);

    // 身份与摘要冲突在使用代码前拒绝，不能借复用跳过声明绑定。
    let mismatch = Opened {
        artifact: artifact.clone(),
        library: library.clone(),
    }
    .into_library(&config, Some(&"0".repeat(64)));
    assert!(matches!(mismatch, Err(Error::Configuration(_))));

    let mut changed = config.clone();
    let ComponentTarget::Assembly { definition, .. } = &mut changed.target
    else {
        unreachable!()
    };
    definition.provides[0]
        .methods
        .values_mut()
        .next()
        .unwrap()
        .arguments
        .push(composition_compat::Shape::Bool);
    let rejected = loading::prepare(
        &app,
        &authority,
        changed,
        None,
        vec![],
        &[],
        loading::CodeSource {
            expected: Some(artifact.sha256()),
            opened: Some(Opened {
                artifact: artifact.clone(),
                library: library.clone(),
            }),
        },
    )
    .await;
    assert!(rejected.is_err(), "复用代码仍须拒绝错配工厂声明");
    drop(rejected);

    let original = std::fs::read(artifact.path()).unwrap();
    std::fs::write(artifact.path(), vec![b'x'; original.len()]).unwrap();
    // SAFETY: 摘要故意失配；下一次发现必须在 dlopen 前拒绝。
    let rejected = unsafe { artifact.open_definition(&app, Wire::Null).await };
    assert!(matches!(rejected, Err(magumu::distribution::Error::Abi(_))));
    drop(rejected);
    app.shutdown().await.unwrap();
    library.drain().await.unwrap();
    assert_eq!(library.live_instances(), 0);
    assert_eq!(app.executor().live_endpoints(), 0);
    assert!(library.try_close().is_ok());
}
