# 双部署薄模块

包名 composition_dual_components_module，唯一产物为 cdylib

只调用 composition_native::sdk::Module::from_component::<composition_dual_components::Deployment>() 并 export_module，不添加业务实现、依赖列表、方法分派、宿主目录或 runtime

唯一锁文件及 target 都在工作区根；开发与测试不启用 debug/incremental。正常卸载先关闭调用 Scope、退役整树、清理回执并释放对象，失败清理保留代码租约
