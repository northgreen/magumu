//! 官方模块从宿主邻接根发现；元数据、路径与加载前摘要边界回归。
use magumu::distribution::{Error, Installation};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[test]
fn official_component_inventory_matches_current_factory_interface() {
    use composition_compat::{
        ExportObject, portable::factory::ComponentModule,
    };
    let document: Value =
        serde_json::from_str(include_str!("../distribution.json")).unwrap();
    let expected = ComponentModule::interface_id();
    let modules = document["modules"].as_array().unwrap();
    // 七个官方组件共用同一工厂导出器；语言后端保留独立接口。
    let mut checked = 0;
    for module in modules {
        let interface: composition_compat::InterfaceId =
            serde_json::from_value(module["interface"].clone()).unwrap();
        if interface.namespace != expected.namespace
            || interface.name != expected.name
        {
            continue;
        }
        assert_eq!(interface, expected, "{}", module["name"]);
        checked += 1;
    }
    assert_eq!(checked, 7);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "需先重建官方模块并设置 MAGUMU_TEST_RELEASE 指向真实装配"]
async fn real_official_component_contracts_and_business_probes() {
    use composition_compat::{
        ExportObject, portable::factory::ComponentModule,
    };
    let release = std::env::var_os("MAGUMU_TEST_RELEASE")
        .expect("请指定已重建官方模块的真实装配目录");
    let executable = Path::new(&release)
        .join(format!("magumu{}", std::env::consts::EXE_SUFFIX));
    let installation = Installation::from_executable(&executable).unwrap();
    let expected = ComponentModule::contract();
    let mut checked = 0;
    for name in installation.module_names() {
        let artifact = installation.module(name).unwrap();
        if artifact.interface().name != expected.interface.name {
            continue;
        }
        // SAFETY: 验收目录由调用者指定，加载器先核对冻结映像摘要。
        let library = unsafe { artifact.open().await }.unwrap();
        assert_eq!(
            library.contract().fingerprint().unwrap(),
            expected.fingerprint().unwrap(),
            "{name}",
        );
        library.drain().await.unwrap();
        drop(library);
        checked += 1;
    }
    composition_native::NativeLibrary::finish_retired()
        .await
        .unwrap();
    assert_eq!(checked, 7, "验收需包含全部官方组件");
    // 此命令真实激活主题、语法、VCS、文档四组件，并执行业务及退役探测。
    let output = Command::new(executable)
        .args(["modules", "verify"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr),
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verified"], true);
    assert_eq!(report["modules"].as_array().unwrap().len(), 8);
}

struct Fixture {
    root: tempfile::TempDir,
    executable: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("magumu");
        std::fs::write(&executable, "trusted-host-fixture").unwrap();
        std::fs::create_dir(root.path().join("modules")).unwrap();
        let path = root.path().join("modules/official.so");
        std::fs::write(&path, "original-module-fixture").unwrap();
        let fixture = Self { root, executable };
        fixture.write(fixture.manifest());
        fixture
    }
    fn manifest(&self) -> Value {
        let path = self.root.path().join("modules/official.so");
        let bytes = std::fs::read(&path).unwrap();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().unwrap().permissions().mode() & 0o777
        };
        #[cfg(not(unix))]
        let mode = 0o644;
        json!({
            "format": 1,
            "files": {
                "modules/official.so": {
                    "sha256": format!("{:x}", Sha256::digest(&bytes)),
                    "size": bytes.len(),
                    "mode": mode,
                },
            },
            "modules": [{
                "name": "official",
                "role": "test",
                "path": "modules/official.so",
                "interface": {"namespace": "test", "name": "fixture", "major": 1},
            }],
        })
    }
    fn write(&self, document: Value) {
        std::fs::write(
            self.root.path().join("release-manifest.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
    }
    fn discover(&self) -> Result<Installation, Error> {
        Installation::from_executable(&self.executable)
    }
}

#[test]
fn selected_artifact_is_bound_to_real_host_directory() {
    let fixture = Fixture::new();
    let installation = fixture.discover().unwrap();
    assert_eq!(installation.root(), fixture.root.path());
    assert_eq!(
        installation.module_names().collect::<Vec<_>>(),
        ["official"]
    );
    let module = installation.module("official").unwrap();
    assert_eq!(module.name(), "official");
    assert_eq!(module.role(), "test");
    assert_eq!(
        module.path(),
        fixture.root.path().join("modules/official.so")
    );
    assert_eq!(module.sha256().len(), 64);
    assert!(matches!(
        installation.module("undeclared"),
        Err(Error::ModuleNotDeclared(_)),
    ));
}

#[test]
fn missing_manifest_and_missing_artifact_have_distinct_errors() {
    let fixture = Fixture::new();
    let installation = fixture.discover().unwrap();
    std::fs::remove_file(fixture.root.path().join("modules/official.so"))
        .unwrap();
    assert!(matches!(
        installation.module("official"),
        Err(Error::ArtifactMissing(_)),
    ));
    std::fs::remove_file(fixture.root.path().join("release-manifest.json"))
        .unwrap();
    assert!(matches!(fixture.discover(), Err(Error::NotInstalled(_))));
}

#[test]
fn malformed_versions_paths_duplicates_and_metadata_are_rejected() {
    let fixture = Fixture::new();
    for (pointer, replacement) in [
        ("/format", json!(2)),
        ("/format", json!(true)),
        ("/format", json!(1.0)),
        ("/files/modules~1official.so/mode", json!(0o4644)),
        ("/files/modules~1official.so/size", json!(-1)),
        ("/files/modules~1official.so/sha256", json!("invalid")),
        ("/modules/0/path", json!("../project.so")),
        ("/modules/0/path", json!("modules//official.so")),
        ("/modules/0/name", json!("")),
    ] {
        let mut document = fixture.manifest();
        *document.pointer_mut(pointer).unwrap() = replacement;
        fixture.write(document);
        assert!(matches!(fixture.discover(), Err(Error::InvalidManifest(_))));
    }
    let mut document = fixture.manifest();
    let duplicate = document["modules"][0].clone();
    document["modules"].as_array_mut().unwrap().push(duplicate);
    fixture.write(document);
    assert!(matches!(fixture.discover(), Err(Error::InvalidManifest(_))));
}

#[test]
fn duplicate_file_keys_are_rejected_at_json_boundary() {
    let fixture = Fixture::new();
    let entry = fixture.manifest()["files"]["modules/official.so"].to_string();
    let document = format!(
        "{{\"format\":1,\"files\":{{\"modules/official.so\":{entry},\
         \"modules/official.so\":{entry}}},\"modules\":[]}}",
    );
    std::fs::write(fixture.root.path().join("release-manifest.json"), document)
        .unwrap();
    assert!(matches!(fixture.discover(), Err(Error::InvalidManifest(_))));
}

#[cfg(unix)]
#[test]
fn directory_and_artifact_symlinks_are_rejected() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let installation = fixture.discover().unwrap();
    let artifact = fixture.root.path().join("modules/official.so");
    std::fs::rename(&artifact, fixture.root.path().join("replacement.so"))
        .unwrap();
    symlink("../replacement.so", &artifact).unwrap();
    assert!(matches!(
        installation.module("official"),
        Err(Error::Integrity(_))
    ));
    std::fs::remove_file(&artifact).unwrap();
    std::fs::remove_dir(fixture.root.path().join("modules")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("official.so"), "foreign").unwrap();
    symlink(outside.path(), fixture.root.path().join("modules")).unwrap();
    assert!(matches!(
        installation.module("official"),
        Err(Error::Integrity(_))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn changed_code_is_rejected_before_native_entry_execution() {
    let fixture = Fixture::new();
    let installation = fixture.discover().unwrap();
    let module = installation.module("official").unwrap();
    let path = fixture.root.path().join("modules/official.so");
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, vec![b'x'; original.len()]).unwrap();
    // SAFETY: 摘要故意失配；加载器必须在任何代码入口执行前拒绝该文件。
    let result = unsafe { module.open().await };
    assert!(matches!(result, Err(Error::Abi(_))));
    assert!(result.err().unwrap().to_string().contains("摘要"));
}

#[test]
fn process_discovery_never_searches_project_same_name() {
    let fixture = Fixture::new();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "current_process_probe"])
        .current_dir(fixture.root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
#[ignore = "由隔离子进程运行，验证真实可执行文件目录而非项目目录"]
fn current_process_probe() {
    assert!(matches!(
        Installation::current(),
        Err(Error::NotInstalled(_))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn real_installed_module_uses_existing_stable_abi() {
    let Some(release) = std::env::var_os("MAGUMU_TEST_RELEASE") else {
        return;
    };
    let installation =
        Installation::from_executable(Path::new(&release).join("magumu"))
            .unwrap();
    let module = installation.module("composition_language_lua").unwrap();
    // SAFETY: 该变量只由隔离发布验收指定，内容为本工作区实际构建的官方库。
    let library = unsafe { module.open().await }.unwrap();
    assert_eq!(
        library.contract().interface,
        composition_compat::language::identity("lua", 2),
    );
    library.drain().await.unwrap();
}
