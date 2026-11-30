//! 测试显式定位独立DLL；生产代码没有环境变量或路径后备。
pub fn module() -> magumu_acp::ModuleLocation {
    let path =
        std::env::var_os("MAGUMU_ACP_TEST_MODULE").expect("测试须显式提供MAGUMU_ACP_TEST_MODULE");
    magumu_acp::ModuleLocation::for_development(path).unwrap()
}
