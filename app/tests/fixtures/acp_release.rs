//! 测试显式组装最小官方发布物；生产宿主只看清单，忽略环境与项目同名库。
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn stage(binary: &Path) -> tempfile::TempDir {
    let release = tempfile::tempdir().unwrap();
    let root = release.path();
    std::fs::copy(
        binary,
        root.join(format!("magumu{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    std::fs::create_dir(root.join("modules")).unwrap();
    let source =
        std::env::var_os("MAGUMU_ACP_TEST_MODULE").expect("测试须显式提供MAGUMU_ACP_TEST_MODULE");
    let name = format!(
        "{}magumu_acp_module{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let relative = format!("modules/{name}");
    let path = root.join(&relative);
    std::fs::copy(source, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().unwrap().permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    let mut files = serde_json::Map::new();
    std::fs::write(root.join("runtime.lock"), []).unwrap();
    files.insert(
        "runtime.lock".into(),
        serde_json::json!({
            "sha256": format!("{:x}", Sha256::digest([])),
            "size": 0, "mode": 0o644,
        }),
    );
    files.insert(
        relative.clone(),
        serde_json::json!({
            "sha256": format!("{:x}", Sha256::digest(&bytes)),
            "size": bytes.len(), "mode": mode,
        }),
    );
    let mut manifest = serde_json::json!({
        "format": 1, "files": files,
        "modules": [{
            "name": "magumu_acp_module", "role": "acp",
            "path": relative,
            "interface": {
                "namespace": "composition", "name": "component_module", "major": 1,
            },
        }],
    });
    // 生产启动已有独立VCS装配；测试显式提供其发布文件，避免ACP测试绕过启动链。
    let vcs = std::env::var_os("MAGUMU_ACP_TEST_VCS_MODULE")
        .expect("测试须显式提供MAGUMU_ACP_TEST_VCS_MODULE");
    let name = format!(
        "{}magumu_vcs_module{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let relative = format!("modules/{name}");
    let path = root.join(&relative);
    std::fs::copy(vcs, &path).unwrap();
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
        "size": bytes.len(), "mode": mode,
    });
    manifest["modules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "magumu_vcs_module", "role": "vcs", "path": relative,
            "interface": {"namespace":"composition", "name":"component_module", "major":1},
        }));
    std::fs::write(
        root.join("release-manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    release
}
