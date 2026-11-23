//! 输出 writer 须在读取指针前拒绝超长、空指针及重复输出
use super::*;

#[test]
fn writer_rejects_oversized_null_and_repeated_output_without_partial_acceptance() {
    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    let bytes = [0x92, 2, 0xc0];
    unsafe { copy_output(user, bytes.as_ptr(), bytes.len()) };
    assert_eq!(output.bytes, bytes);
    assert!(!output.invalid);
    unsafe { copy_output(user, bytes.as_ptr(), bytes.len()) };
    assert!(output.invalid);
    assert_eq!(output.bytes, bytes);

    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    // A one-byte pointer is safe here: the length check must happen before read.
    unsafe { copy_output(user, bytes.as_ptr(), crate::codec::MAX_FRAME_BYTES + 1) };
    assert!(output.invalid);
    assert!(output.bytes.is_empty());

    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    unsafe { copy_output(user, std::ptr::null(), 0) };
    assert!(output.invalid);
    assert!(output.bytes.is_empty());
}
