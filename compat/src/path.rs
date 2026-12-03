//! 跨语言路径值：保留原平台编码，由消费侧执行文件访问与授权。
use crate::{Bytes, ComponentValue, Error, PortableValue, Result};
use std::path::PathBuf;

/// 携带原平台表示的路径；转换到其他平台时明确拒绝。
///
/// 名义身份保持 `agent.path/v1`，现有组件的契约指纹沿用。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "agent.path", version = 1)]
pub enum PathValue {
    /// Unix 路径的原始字节表示。
    Unix {
        /// OsString 原始字节，完整保留非 UTF-8 数据。
        bytes: Bytes,
    },
    /// Windows 路径的原始 UTF-16 表示。
    Windows {
        /// 原始宽字符单元，完整保留孤立代理项。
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
