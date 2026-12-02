//! 正式 Deployment 及薄入口的固定宿主回归，不依赖根 member 已注册
use composition_compat::{ComponentValue, Error, ExportObject, Value};
use composition_dual_components::{
    Audit, AuditClient, Child, Deployment, DeploymentInputs, Echo, EchoClient,
    EchoInputs, Greeter, GreeterClient, GreeterInputs,
};
use composition_host::{Application, ComponentAssembly};
use composition_native::NativeLibrary;
use sha2::{Digest, Sha256};

fn inputs() -> DeploymentInputs {
    DeploymentInputs {
        greeter: GreeterInputs {
            prefix: "echo:".into(),
        },
        echo: EchoInputs {
            greeter_name: "greeter".into(),
            suffix: "!".into(),
            fail_initialize: false,
            fail_cleanup: false,
            with_child: true,
        },
    }
}

#[test]
fn formal_product_runs_with_the_actual_thin_module_source() {
    let program = std::env::var_os("DUAL_COMPONENTS_BIN");
    let program_hash = program
        .as_ref()
        .map(|path| Sha256::digest(std::fs::read(path).unwrap()).to_vec());
    let mut fixture = super::fixture::Fixture::new();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let dependencies = format!(
        "composition_dual_components={{path={:?}}}\n",
        root.join("dual-components"),
    );
    let (path, _) = fixture.build_with_dependencies(
        "formal_product",
        include_str!("../../../dual-components-module/src/lib.rs"),
        &dependencies,
    );
    if let Some(program) = program {
        assert_eq!(
            Sha256::digest(std::fs::read(&program).unwrap()).to_vec(),
            program_hash.unwrap(),
            "正式示例宿主不能在模块构建时改变",
        );
        // 固定已构建的正式示例程序，验证真实CLI而不在测试内重编译宿主
        let output = std::process::Command::new(&program)
            .arg("ffi")
            .arg(&path)
            .env("TMPDIR", fixture.directory())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "CLI stdout: {}\nCLI stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("已卸载"));
        let manifest = fixture.directory().join("dual-components.json");
        let output = std::process::Command::new(&program)
            .arg("manifest")
            .arg(&path)
            .arg(&manifest)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "manifest stderr: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
        assert_eq!(manifest["backend"], "native");
        assert_eq!(manifest["target"]["kind"], "assembly");
        assert_eq!(
            manifest["path"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
        let mut target = manifest["target"].take();
        target.as_object_mut().unwrap().remove("kind");
        let instance: composition_compat::assembly::AssemblyInstance =
            serde_json::from_value(target).unwrap();
        instance.definition.validate(&instance.inputs).unwrap();
        let inputs = DeploymentInputs::from_value(instance.inputs).unwrap();
        assert_eq!(inputs.greeter.prefix, "echo:");
        assert_eq!(inputs.echo.greeter_name, "greeter");
        assert!(inputs.echo.with_child);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "product::isolated_product",
            "--ignored",
            "--nocapture",
        ])
        .env("FORMAL_PRODUCT_MODULE", path)
        .env("TMPDIR", fixture.directory())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
#[ignore = "父测试固定宿主后提供晚编译正式薄模块"]
fn isolated_product() {
    let path = std::env::var_os("FORMAL_PRODUCT_MODULE").unwrap();
    // SAFETY: 模块由父测试从正式薄入口本地构建，不接收远程代码
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            for external in [false, true] {
                exercise(&library, external).await;
            }
        }));
    assert!(library.try_close().is_ok());
}

async fn external(
    app: &Application,
    library: &NativeLibrary,
) -> composition_host::PreparedAssembly {
    let library = library.clone();
    app.provide(library.contract().clone(), move |owner, executor| {
        let library = library.clone();
        Box::pin(async move { library.object(&executor, owner) })
    })
    .await
    .unwrap();
    let name =
        composition_compat::portable::factory::ComponentModule::interface_id()
            .key();
    let scope = app.scope_root("prepare", vec![name.clone()]).await.unwrap();
    let object = scope.require(&name).await.unwrap();
    let prepared = app
        .prepare_component_module(
            object,
            scope.context(),
            inputs().into_value().unwrap(),
        )
        .await
        .unwrap();
    scope.close().await.unwrap();
    prepared
}

async fn exercise(library: &NativeLibrary, use_external: bool) {
    let app = Application::new();
    app.start().await.unwrap();
    let prepared = if use_external {
        external(&app, library).await
    } else {
        Deployment::prepare(inputs()).unwrap()
    };
    // 仅创建/准备工厂没有发布业务或初始化其依赖
    for identity in [Greeter::interface_id(), Echo::interface_id()] {
        assert!(app.provider(&identity.key()).await.unwrap().is_none());
    }
    let installed = app.install_prepared(prepared).await.unwrap();
    let root = app
        .provider(&Greeter::interface_id().key())
        .await
        .unwrap()
        .unwrap();
    let child = app
        .provider(&Echo::interface_id().key())
        .await
        .unwrap()
        .unwrap();
    let grandchild = app
        .provider(&Child::interface_id().key())
        .await
        .unwrap()
        .unwrap();
    let status = app.status().await.unwrap();
    assert_eq!(status.get(child.fiber).unwrap().parent, Some(root.fiber));
    assert_eq!(
        status.get(grandchild.fiber).unwrap().parent,
        Some(child.fiber)
    );
    let scope = app
        .scope_root(
            "product.consumer",
            vec![
                Echo::interface_id().key(),
                Audit::interface_id().key(),
                Greeter::interface_id().key(),
            ],
        )
        .await
        .unwrap();
    let echo = EchoClient::new(
        scope.require(&Echo::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let audit = AuditClient::new(
        scope.require(&Audit::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let greeter = GreeterClient::new(
        scope.require(&Greeter::interface_id().key()).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    assert_eq!(audit.initialized().await.unwrap(), 1);
    assert_eq!(greeter.live().await.unwrap(), 1);
    assert_eq!(greeter.initializing().await.unwrap(), 1);
    assert_eq!(
        echo.greet("hello".into()).await.unwrap(),
        ("echo:hello!".into(), u64::MAX)
    );
    assert_eq!(
        echo.parallel().await.unwrap(),
        ("echo:left".into(), "echo:right".into())
    );
    super::callbacks(&app, &scope, &echo).await;
    echo.acquire().await.unwrap();
    assert!(matches!(echo.bad_output().await, Err(Error::ValueType(_))));
    let reference = echo.counter().await.unwrap();
    let Value::Object(object) = reference.object.into_value() else {
        panic!("返回对象必须恢复为真实宿主 Object");
    };
    assert_eq!(object.owner_identity(), child);
    super::cancel_observation(&echo, &audit).await;
    scope.close().await.unwrap();
    drop((object, echo, audit, greeter));
    let observation = app
        .scope_root("clean", vec![Audit::interface_id().key()])
        .await
        .unwrap();
    let audit = AuditClient::new(
        observation
            .require(&Audit::interface_id().key())
            .await
            .unwrap(),
        observation.context(),
    )
    .unwrap();
    assert_eq!(audit.live().await.unwrap(), 0);
    observation.close().await.unwrap();
    drop(audit);
    installed.retire().await.unwrap();
    drop(installed);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert_eq!(library.live_instances(), 0);
}
