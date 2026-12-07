//! CLI 启动与日志设置的所有者；独立声明不扩张 version2 配置文件。
use composition_config::JsonSchema;
use magumu_run_controller::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, str::FromStr};

/// 可信 CLI 的启动设置投影；修改需重启，不写回文件。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(crate = "composition_config::schemars")]
pub struct LaunchSettings {
    /// --memory：不写业务 Journal；不关闭诊断日志。
    pub memory: bool,
    /// --journal：业务 Journal 路径，与 memory 互斥。
    pub journal: Option<PathBuf>,
    /// --no-log：关闭诊断文件，与 log_directory 互斥。
    pub no_log: bool,
    /// --log-dir：诊断目录；相对运行目录，省略采用用户状态目录。
    pub log_directory: Option<PathBuf>,
    /// --log-level / MAGUMU_LOG：off/error/warn/info/debug/trace。
    /// 省略使用 info；仅本项目日志目标生效，级别由运行时解析器核对。
    #[serde(default = "info")]
    pub log_level: String,
}
fn info() -> String {
    "info".into()
}
impl Default for LaunchSettings {
    fn default() -> Self {
        Self {
            memory: false,
            journal: None,
            no_log: false,
            log_directory: None,
            log_level: info(),
        }
    }
}
impl LaunchSettings {
    /// 保留具名运行时检查；Schema 不承诺文件权限或日志服务可用。
    pub fn validate(&self) -> Result<()> {
        if self.memory && self.journal.is_some() {
            return Err(Error::Configuration(
                "--memory and --journal are mutually exclusive".into(),
            ));
        }
        if self.no_log && self.log_directory.is_some() {
            return Err(Error::Configuration(
                "--no-log 与 --log-dir 互斥".into(),
            ));
        }
        tracing_subscriber::filter::LevelFilter::from_str(&self.log_level)
            .map_err(|_| {
                Error::Configuration(
                    "--log-level 必须为 off/error/warn/info/debug/trace".into(),
                )
            })?;
        Ok(())
    }
}
