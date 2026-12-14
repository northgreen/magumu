//! 测试组装真实官方发布物；环境覆盖仅用于测试，生产宿主仍只信清单。
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 显式覆盖优先；默认读取主 runner 预编译的工作区 debug 产物。
fn module_source(variable: &str, name: &str) -> PathBuf {
    let package = match name {
        "magumu_acp_module" => None,
        "magumu_vcs_module" => Some("magumu_vcs_provider"),
        "magumu_mcp_module" => Some("magumu_mcp"),
        "magumu_document_formats_module" => Some("magumu_document_formats"),
        _ => panic!("未知官方测试模块：{name}"),
    };
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let source = std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let target = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| workspace.join("target"));
            let mut directory = workspace.join(target).join("debug");
            if package.is_some() {
                directory.push("examples");
            }
            directory.join(format!(
                "{}{name}{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
        });
    let build = match package {
        Some(package) => {
            format!("cargo build -p {package} --example {name}")
        }
        None => format!("cargo build -p {name}"),
    };
    assert!(
        source.is_file(),
        "官方测试模块 {name} 缺失：{}（覆盖变量 {variable}）；\
         请在工作区根运行 {build}",
        source.display()
    );
    source
}

/// 将真实模块及摘要一起登记，覆盖完整生产启动链。
fn stage_module(
    root: &Path,
    manifest: &mut serde_json::Value,
    variable: &str,
    name: &str,
    role: &str,
) {
    let source = module_source(variable, name);
    let filename = format!(
        "{}{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let relative = format!("modules/{filename}");
    let path = root.join(&relative);
    std::fs::copy(&source, &path).unwrap_or_else(|error| {
        panic!("复制测试模块 {} 失败：{error}", source.display())
    });
    let bytes = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().unwrap().permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    manifest["files"][&relative] = serde_json::json!({
        "sha256": format!("{:x}", Sha256::digest(&bytes)),
        "size": bytes.len(),
        "mode": mode,
    });
    let distribution: serde_json::Value =
        serde_json::from_str(include_str!("../../distribution.json")).unwrap();
    let interface = distribution["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name && entry["role"] == role)
        .expect("测试模块须存在于正式发行清单")["interface"]
        .clone();
    manifest["modules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": name,
            "role": role,
            "path": relative,
            "interface": interface,
        }));
}

pub fn stage(binary: &Path) -> tempfile::TempDir {
    let release = tempfile::tempdir().unwrap();
    let root = release.path();
    std::fs::copy(
        binary,
        root.join(format!("magumu{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    std::fs::create_dir(root.join("modules")).unwrap();
    std::fs::write(root.join("runtime.lock"), []).unwrap();
    let mut manifest = serde_json::json!({
        "format": 1,
        "files": {
            "runtime.lock": {
                "sha256": format!("{:x}", Sha256::digest([])),
                "size": 0,
                "mode": 0o644,
            },
        },
        "modules": [],
    });
    // ACP 保持首项，分发安全测试按此位置修改其清单记录。
    for (variable, name, role) in [
        ("MAGUMU_ACP_TEST_MODULE", "magumu_acp_module", "acp"),
        ("MAGUMU_ACP_TEST_VCS_MODULE", "magumu_vcs_module", "vcs"),
        ("MAGUMU_ACP_TEST_MCP_MODULE", "magumu_mcp_module", "mcp"),
        (
            "MAGUMU_ACP_TEST_DOCUMENT_MODULE",
            "magumu_document_formats_module",
            "document-reader",
        ),
    ] {
        stage_module(root, &mut manifest, variable, name, role);
    }
    std::fs::write(
        root.join("release-manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    release
}
