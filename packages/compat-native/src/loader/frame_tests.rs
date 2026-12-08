//! 输出 writer 须在读取指针前拒绝超长、空指针及重复输出
use super::*;

#[test]
fn writer_rejects_invalid_output_without_partial_acceptance() {
    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    let bytes = [0x92, 2, 0xc0];
    // SAFETY: user points to the live FrameOutput above; bytes is a valid
    // slice. The writer copies before returning.
    unsafe { copy_output(user, bytes.as_ptr(), bytes.len()) };
    assert_eq!(output.bytes, bytes);
    assert!(!output.invalid);
    // SAFETY: same live output and input slice as the call above.
    unsafe { copy_output(user, bytes.as_ptr(), bytes.len()) };
    assert!(output.invalid);
    assert_eq!(output.bytes, bytes);

    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    // A one-byte pointer is safe here: the length check must happen before read.
    // SAFETY: output is live and the oversized length is rejected before any
    // dereference of the one-byte pointer.
    unsafe {
        copy_output(user, bytes.as_ptr(), crate::codec::MAX_FRAME_BYTES + 1)
    };
    assert!(output.invalid);
    assert!(output.bytes.is_empty());

    let mut output = FrameOutput::default();
    let user = (&mut output as *mut FrameOutput).cast();
    // SAFETY: output is live; a null pointer with length zero is rejected by
    // the writer before any read.
    unsafe { copy_output(user, std::ptr::null(), 0) };
    assert!(output.invalid);
    assert!(output.bytes.is_empty());
}
