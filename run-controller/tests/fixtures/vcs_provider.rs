//! VCS 合同测试显式装配实现；正式应用的邻接模块发现由安装包验收覆盖。

pub async fn install(application: &magumu_run_controller::Application) {
    let backend =
        std::rc::Rc::new(magumu_vcs_provider::ProcessBackend::default());
    magumu_vcs_provider::install_backend(application, backend)
        .await
        .unwrap();
}
