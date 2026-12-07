//! 账本复用 PathValue 的平台分支，禁止将路径降成 JSON 字符串。
use composition_compat::Bytes;
use composition_compat::path::PathValue;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Encoding {
    Unix { bytes: Vec<u8> },
    Windows { units: Vec<u16> },
}

pub(super) fn serialize<S: serde::Serializer>(
    path: &PathValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let encoding = match path {
        PathValue::Unix {
            bytes: Bytes(bytes),
        } => Encoding::Unix {
            bytes: bytes.clone(),
        },
        PathValue::Windows { units } => Encoding::Windows {
            units: units.clone(),
        },
    };
    encoding.serialize(serializer)
}

pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<PathValue, D::Error> {
    let path = match Encoding::deserialize(deserializer)? {
        Encoding::Unix { bytes } => PathValue::Unix {
            bytes: Bytes(bytes),
        },
        Encoding::Windows { units } => PathValue::Windows { units },
    };
    // 外平台、NUL、相对路径都不能成为本机清理授权。
    let native = std::path::PathBuf::try_from(path.clone())
        .map_err(serde::de::Error::custom)?;
    if !native.is_absolute()
        || native.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(serde::de::Error::custom("invalid absolute native path"));
    }
    Ok(path)
}
