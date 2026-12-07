//! 知识子系统的离线配置声明，不打开数据库或启动维护。

/// 发布默认关闭的维护设置；授权、模型就绪和预算仍由运行时检查。
pub fn schema() -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<crate::MaintenanceConfig>();
    serde_json::to_value(schema).expect("Schema contains JSON data")
}
