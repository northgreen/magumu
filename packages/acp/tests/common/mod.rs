//! 测试显式定位独立DLL；生产代码没有环境变量或路径后备。
pub fn module() -> magumu_acp::ModuleLocation {
    let path = std::env::var_os("MAGUMU_ACP_TEST_MODULE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let target = std::env::var_os("CARGO_TARGET_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .ancestors()
                        .nth(2)
                        .unwrap()
                        .join("target")
                });
            target.join("debug").join(format!(
                "{}magumu_acp_module{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX,
            ))
        });
    assert!(
        path.is_file(),
        "请先运行 cargo build -p magumu_acp_module，或指定 MAGUMU_ACP_TEST_MODULE"
    );
    magumu_acp::ModuleLocation::for_development(path).unwrap()
}
