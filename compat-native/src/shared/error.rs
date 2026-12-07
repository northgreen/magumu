//! ABI仍使用既有错误字符串槽；中立调用用版本化二进制错误信封保留可移植分类
use crate::Wire;
use composition_compat::Error;
const PREFIX: &str = "!composition.call-error/v1!";

pub(crate) fn encode(error: Error) -> String {
    let (kind, detail) = match error {
        Error::CapabilityRevoked => ("revoked", String::new()),
        Error::Closed => ("closed", String::new()),
        Error::UnknownMethod(v) => ("method", v),
        Error::UnknownInterface(v) => ("interface", v),
        Error::ContractMismatch(v) => ("mismatch", v),
        Error::InvalidContract(v) => ("contract", v),
        Error::InvalidDefinition(v) => ("definition", v),
        Error::InvalidOperation(v) => ("operation", v),
        Error::Duplicate(v) => ("duplicate", v),
        Error::Script(v) => ("script", v),
        Error::ValueType(v) => ("type", v.into()),
        Error::InvalidValue { path, expected } => {
            return packet(
                "value",
                Wire::List(vec![Wire::String(path), Wire::String(expected)]),
            );
        }
        // 原生ABI/损坏协议和内核快照不是业务DTO；保留现有明确NativeRemote边界
        other => return other.to_string(),
    };
    packet(kind, Wire::String(detail))
}
fn packet(kind: &str, value: Wire) -> String {
    let wire = Wire::Variant {
        type_name: "composition.call-error/v1".into(),
        case: kind.into(),
        value: Box::new(value),
    };
    let Ok(bytes) = crate::codec::encode(&wire) else {
        return "call error exceeds native encoding budget".into();
    };
    let mut output = String::from(PREFIX);
    use std::fmt::Write;
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}
pub(crate) fn decode(message: String) -> Error {
    unpack(&message).unwrap_or(Error::NativeRemote(message))
}
fn unpack(message: &str) -> Option<Error> {
    let text = message.strip_prefix(PREFIX)?;
    if text.len() % 2 != 0 || text.len() > 2 * crate::codec::MAX_FRAME_BYTES {
        return None;
    }
    let bytes = text
        .as_bytes()
        .chunks_exact(2)
        .map(|chunk| {
            let text = std::str::from_utf8(chunk).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect::<Option<Vec<_>>>()?;
    let Wire::Variant {
        type_name,
        case,
        value,
    } = crate::codec::decode(&bytes).ok()?
    else {
        return None;
    };
    if type_name != "composition.call-error/v1" {
        return None;
    }
    if case == "value" {
        let Wire::List(mut values) = *value else {
            return None;
        };
        if values.len() != 2 {
            return None;
        }
        let (Wire::String(expected), Wire::String(path)) =
            (values.pop()?, values.pop()?)
        else {
            return None;
        };
        return Some(Error::InvalidValue { path, expected });
    }
    let Wire::String(detail) = *value else {
        return None;
    };
    Some(match case.as_str() {
        "revoked" => Error::CapabilityRevoked,
        "closed" => Error::Closed,
        "method" => Error::UnknownMethod(detail),
        "interface" => Error::UnknownInterface(detail),
        "mismatch" => Error::ContractMismatch(detail),
        "contract" => Error::InvalidContract(detail),
        "definition" => Error::InvalidDefinition(detail),
        "operation" => Error::InvalidOperation(detail),
        "duplicate" => Error::Duplicate(detail),
        "script" => Error::Script(detail),
        "type" => Error::ValueType("remote value"),
        _ => return None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_errors_keep_class_and_paths_without_json() {
        let errors = [
            Error::CapabilityRevoked,
            Error::Closed,
            Error::Script("business".into()),
            Error::UnknownMethod("missing".into()),
            Error::InvalidValue {
                path: "output.field".into(),
                expected: "u64".into(),
            },
        ];
        for error in errors {
            assert_eq!(decode(encode(error.clone())), error);
        }
        assert_eq!(
            decode("plain legacy failure".into()),
            Error::NativeRemote("plain legacy failure".into())
        );
        assert!(matches!(
            decode(format!("{PREFIX}not-hex")),
            Error::NativeRemote(_)
        ));
    }
}
