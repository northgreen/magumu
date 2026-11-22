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
    pub fn new(contract: Contract) -> Result<Self> {
        let fingerprint = contract.fingerprint()?;
        Ok(Self(Arc::new(Description {
            contract,
            fingerprint,
        })))
    }
    pub fn contract(&self) -> &Contract {
        &self.0.contract
    }
    pub fn fingerprint(&self) -> &str {
        &self.0.fingerprint
    }
    pub fn check_arguments(&self, method: &str, values: &[Value]) -> Result<()> {
        self.0.contract.check_arguments_validated(method, values)
    }
    pub fn check_output(&self, method: &str, value: &Value) -> Result<()> {
        self.0.contract.check_output_validated(method, value)
    }
}
