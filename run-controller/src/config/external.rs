//! 受信stdio Agent进程声明；凭据仅通过显式环境变量引用传入。
use super::*;

/// 完整外部Agent连接，不是模型Provider。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalAgent {
    /// 受信可执行文件的绝对路径；直接argv启动，不经过shell。
    pub program: PathBuf,
    /// 逐项传递的参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// 目标变量名到宿主变量名；仅转交明确列出的凭据。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl ExternalAgent {
    pub(super) fn validate(&self) -> Result<()> {
        if !self.program.is_absolute()
            || self.args.len() > 128
            || self.env.len() > 64
            || self.args.iter().any(|arg| arg.contains('\0'))
            || self.env.iter().any(|(target, source)| {
                target.is_empty()
                    || source.is_empty()
                    || target.contains(['=', '\0'])
                    || source.contains(['=', '\0'])
            })
        {
            return Err(Error::Configuration("外部Agent启动声明无效".into()));
        }
        Ok(())
    }
}
