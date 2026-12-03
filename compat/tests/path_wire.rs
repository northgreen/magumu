//! 路径协议在原生编码与组件值之间无损往返。
#[cfg(windows)]
use composition_compat::Bytes;
use composition_compat::{
    ComponentValue, Error, PortableValue, Shape, path::PathValue,
};
use proptest::prelude::*;
use std::{collections::BTreeMap, path::PathBuf};

#[test]
fn path_keeps_its_portable_nominal_identity() {
    fn portable<T: PortableValue>() {}
    portable::<PathValue>();
    let mut types = BTreeMap::new();
    assert_eq!(
        PathValue::shape(&mut types),
        Shape::Ref("agent.path/v1".into()),
    );
    assert!(types.contains_key("agent.path/v1"));
}

#[cfg(unix)]
proptest! {
    #[test]
    fn unix_paths_roundtrip_original_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
        let encoded = PathValue::from(path.clone()).into_value().unwrap();
        let decoded = PathValue::from_value(encoded).unwrap();
        prop_assert_eq!(PathBuf::try_from(decoded).unwrap(), path);
    }

    #[test]
    fn unix_rejects_foreign_windows_encoding(
        units in prop::collection::vec(any::<u16>(), 0..256),
    ) {
        let wire = PathValue::Windows { units }.into_value().unwrap();
        let decoded = PathValue::from_value(wire).unwrap();
        prop_assert_eq!(
            PathBuf::try_from(decoded),
            Err(Error::ValueType("path for current operating system")),
        );
    }
}

#[cfg(windows)]
proptest! {
    #[test]
    fn windows_paths_roundtrip_original_units(
        units in prop::collection::vec(any::<u16>(), 0..256),
    ) {
        use std::os::windows::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_wide(&units));
        let encoded = PathValue::from(path.clone()).into_value().unwrap();
        let decoded = PathValue::from_value(encoded).unwrap();
        prop_assert_eq!(PathBuf::try_from(decoded).unwrap(), path);
    }

    #[test]
    fn windows_rejects_foreign_unix_encoding(
        bytes in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let wire = PathValue::Unix { bytes: Bytes(bytes) }
            .into_value().unwrap();
        let decoded = PathValue::from_value(wire).unwrap();
        prop_assert_eq!(
            PathBuf::try_from(decoded),
            Err(Error::ValueType("path for current operating system")),
        );
    }
}
