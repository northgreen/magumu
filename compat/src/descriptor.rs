//! 经完整校验的不可变描述；与owner、授权目录、执行租约严格分离。
use crate::{Contract, Result, Value};
use std::sync::Arc;

/// 固定协议可共享类型图和规范指纹。构造时执行完整校验，之后不能修改图。
#[derive(Clone, Debug)]
pub struct ContractDescriptor(Arc<Description>);

#[derive(Debug)]
struct Description {
    contract: Contract,
    fingerprint: String,
}

impl ContractDescriptor {
    /// 完整校验并冻结描述及指纹；非法类型图或身份直接返回错误
    pub fn new(contract: Contract) -> Result<Self> {
        let fingerprint = contract.fingerprint()?;
        Ok(Self(Arc::new(Description {
            contract,
            fingerprint,
        })))
    }
    /// 只读借用描述，禁止调用后再修改类型图
    pub fn contract(&self) -> &Contract {
        &self.0.contract
    }
    /// 借用构造时计算的规范SHA-256指纹
    pub fn fingerprint(&self) -> &str {
        &self.0.fingerprint
    }
    /// 复用已验证类型图，但仍逐值严格校验参数及完整错误路径
    pub fn check_arguments(
        &self,
        method: &str,
        values: &[Value],
    ) -> Result<()> {
        self.0.contract.check_arguments_validated(method, values)
    }
    /// 按冻结形状检查输出；失败不替调用方释放或丢弃资源回执
    pub fn check_output(&self, method: &str, value: &Value) -> Result<()> {
        self.0.contract.check_output_validated(method, value)
    }
}
