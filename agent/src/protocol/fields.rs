//! 容器和操作系统路径的显式字段映射
use super::*;
use composition_compat::{Bytes, Error, Result};

pub(super) trait ProtocolField: Sized {
    type Wire: ComponentValue;
    fn to_wire(self) -> Result<Self::Wire>;
    fn from_wire(value: Self::Wire) -> Result<Self>;
}
identity_field!(String, bool, u16, u32, u64, i32, usize, f64);
identity_field!(crate::instructions::InstructionInventory);
identity_field!(magumu_knowledge::Error);
identity_field!(crate::resources::ResourceError);
identity_field!(crate::resources::Status);
identity_field!(magumu_knowledge::Thinking);
identity_field!(crate::ContextUsage);
identity_field!(crate::lsp::Failure);

impl ProtocolField for serde_json::Value {
    type Wire = Data;
    fn to_wire(self) -> Result<Data> {
        Data::from_json(self)
    }
    fn from_wire(value: Data) -> Result<Self> {
        value.into_json()
    }
}
impl<T: ProtocolField> ProtocolField for Vec<T> {
    type Wire = Vec<T::Wire>;
    fn to_wire(self) -> Result<Self::Wire> {
        self.into_iter().map(ProtocolField::to_wire).collect()
    }
    fn from_wire(value: Self::Wire) -> Result<Self> {
        value.into_iter().map(T::from_wire).collect()
    }
}
// 审计快照共享不可变工具定义；wire仍为完整列表，恢复不依赖进程内缓存。
impl<T: ProtocolField + Clone> ProtocolField for std::sync::Arc<[T]> {
    type Wire = Vec<T::Wire>;
    fn to_wire(self) -> Result<Self::Wire> {
        self.iter().cloned().map(ProtocolField::to_wire).collect()
    }
    fn from_wire(value: Self::Wire) -> Result<Self> {
        value
            .into_iter()
            .map(T::from_wire)
            .collect::<Result<Vec<_>>>()
            .map(Into::into)
    }
}
impl<T: ProtocolField> ProtocolField for Option<T> {
    type Wire = Option<T::Wire>;
    fn to_wire(self) -> Result<Self::Wire> {
        self.map(T::to_wire).transpose()
    }
    fn from_wire(value: Self::Wire) -> Result<Self> {
        value.map(T::from_wire).transpose()
    }
}
impl<T: ProtocolField> ProtocolField for Box<T> {
    type Wire = Box<T::Wire>;
    fn to_wire(self) -> Result<Self::Wire> {
        Ok(Box::new((*self).to_wire()?))
    }
    fn from_wire(value: Self::Wire) -> Result<Self> {
        Ok(Box::new(T::from_wire(*value)?))
    }
}
// 不可变供应商代码只保留文本长度；wire 仍是普通字符串。
impl ProtocolField for Box<str> {
    type Wire = String;
    fn to_wire(self) -> Result<String> {
        Ok(self.into_string())
    }
    fn from_wire(value: String) -> Result<Self> {
        Ok(value.into_boxed_str())
    }
}
// 有类型键不强转字符串；重复键在边界拒绝，避免静默覆盖快照身份。
impl<K: ProtocolField + Ord, V: ProtocolField> ProtocolField
    for BTreeMap<K, V>
{
    type Wire = Vec<(K::Wire, V::Wire)>;
    fn to_wire(self) -> Result<Self::Wire> {
        self.into_iter()
            .map(|(key, value)| Ok((key.to_wire()?, value.to_wire()?)))
            .collect()
    }
    fn from_wire(value: Self::Wire) -> Result<Self> {
        let mut output = BTreeMap::new();
        for (key, value) in value {
            if output
                .insert(K::from_wire(key)?, V::from_wire(value)?)
                .is_some()
            {
                return Err(Error::ValueType("unique typed map key"));
            }
        }
        Ok(output)
    }
}
/// 路径始终携带原平台表示；Unix 原始字节与 Windows UTF-16 均无损。
/// 外平台路径明确拒绝，不按本机分隔符重新解释，也不 lossy 替换字符。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "agent.path", version = 1)]
pub enum PathValue {
    /// Unix 路径的原始字节表示
    Unix {
        /// 不经过 UTF-8 有损转换的 OsString 字节
        bytes: Bytes,
    },
    /// Windows 路径的原始 UTF-16 表示
    Windows {
        /// 不经过替换字符解码的宽字符单元
        units: Vec<u16>,
    },
}
impl From<PathBuf> for PathValue {
    fn from(path: PathBuf) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Self::Unix {
                bytes: Bytes(path.into_os_string().into_vec()),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::Windows {
                units: path.as_os_str().encode_wide().collect(),
            }
        }
    }
}
impl TryFrom<PathValue> for PathBuf {
    type Error = Error;
    fn try_from(path: PathValue) -> Result<Self> {
        match path {
            #[cfg(unix)]
            PathValue::Unix {
                bytes: Bytes(bytes),
            } => {
                use std::os::unix::ffi::OsStringExt;
                Ok(std::ffi::OsString::from_vec(bytes).into())
            }
            #[cfg(windows)]
            PathValue::Windows { units } => {
                use std::os::windows::ffi::OsStringExt;
                Ok(std::ffi::OsString::from_wide(&units).into())
            }
            _ => Err(Error::ValueType("path for current operating system")),
        }
    }
}
impl ProtocolField for PathBuf {
    type Wire = PathValue;
    fn to_wire(self) -> Result<PathValue> {
        Ok(self.into())
    }
    fn from_wire(value: PathValue) -> Result<Self> {
        value.try_into()
    }
}
