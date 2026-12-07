//! 摘要核对必须先于dlopen，不能通过先执行描述入口再核对文件来验证配置。
use composition_native::NativeLibrary;
use proptest::prelude::*;
use sha2::{Digest, Sha256};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn mismatched_frozen_bytes_are_rejected_before_loading(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096)
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("candidate.module");
        std::fs::write(&path, &bytes).unwrap();
        let actual = format!("{:x}", Sha256::digest(&bytes));
        let mut wrong = actual.clone();
        wrong.replace_range(..1, if actual.starts_with('0') { "1" } else { "0" });
        // SAFETY: 独占测试文件的摘要必定不匹配；此路径必须在解释模块字节前拒绝。
        let error = unsafe { NativeLibrary::open_versioned_checked(&path, &wrong) }
            .err().expect("不同摘要不能加载");
        prop_assert!(error.to_string().contains("摘要不一致"));
        prop_assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
#[test]
fn a_matching_hash_does_not_turn_arbitrary_data_into_a_valid_module() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("not-a-library");
    let bytes = b"this file is test data, not executable code";
    std::fs::write(&path, bytes).unwrap();
    let expected = format!("{:x}", Sha256::digest(bytes));
    // SAFETY: 本地固定测试数据没有可执行映像或静态初始化器；必须在加载器中失败。
    let error =
        unsafe { NativeLibrary::open_versioned_checked(path, &expected) }
            .err()
            .expect("摘要匹配不等于ABI合法");
    assert!(!error.to_string().contains("摘要不一致"));
}
