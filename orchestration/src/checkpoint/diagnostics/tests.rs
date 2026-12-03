use super::*;
use proptest::prelude::*;
use std::io::Write;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

proptest! {
    #[test]
    fn checkpoint_timing_sequence_and_terminal_are_private(
        sequence in any::<u64>()
    ) {
        let output = Capture::default();
        let writer = output.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time().with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(move || writer.clone()).finish();
        tracing::subscriber::with_default(subscriber, || {
            assert!(Timing::with_enabled(false, sequence, "disabled")
                .is_none());
            assert!(output.0.lock().unwrap().is_empty());
            let timing = Timing::with_enabled(true, sequence, "writer")
                .unwrap();
            timing.record("queue_wait", "received", None, 1);
            let batch = timing.fork("submit_to_confirmation");
            batch.record("confirmations_cancelled", "cancelled",
                Some(&Error::Cancelled), 0);
            timing.finish("ack_enqueued",
                Some(&Error::Io("secret-path".into())));
            batch.finish("confirmation_received", None);
            drop(Timing::with_enabled(true, sequence, "append_wall"));
        });
        let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
        prop_assert_eq!(text.lines().count(), 5);
        let identity = format!("sequence={sequence}");
        prop_assert!(text.lines().all(|line| line.contains(&identity)));
        prop_assert!(text.contains("ack_enqueued"));
        prop_assert!(text.contains("confirmation_received"));
        prop_assert!(text.contains("dropped"));
        prop_assert!(text.contains("confirmations_cancelled"));
        prop_assert!(text.find("confirmations_cancelled")
            < text.find("confirmation_received"));
        prop_assert!(!text.contains("secret-path"));
    }
}

#[test]
fn checkpoint_timing_std_clock_is_independent_of_tokio_clock() {
    let timing = Timing::with_enabled(true, 0, "clock").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(timing.started.elapsed() >= std::time::Duration::from_millis(2));
}
