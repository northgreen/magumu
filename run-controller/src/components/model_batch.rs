//! 在受管观察者调用之前合并相邻正文；语义事件始终作为刷新边界。
use crate::ModelEvent;
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant};

const EVENTS: usize = 32;
const BYTES: usize = 65_536;
const WAIT: Duration = Duration::from_millis(8);

/// 每次至多保留一个边界事件；输入通道保持原32项背压。
#[derive(Default)]
pub(crate) struct TextBatch {
    pending: Option<ModelEvent>,
    received: u64,
    delivered: u64,
}
impl TextBatch {
    pub(crate) async fn recv(
        &mut self,
        events: &mut mpsc::Receiver<ModelEvent>,
    ) -> Option<ModelEvent> {
        let first = match self.pending.take() {
            Some(event) => event,
            None => {
                let event = events.recv().await?;
                self.received += 1;
                event
            }
        };
        self.delivered += 1;
        let ModelEvent::Text(mut text) = first else {
            return Some(first);
        };
        let deadline = Instant::now() + WAIT;
        for _ in 1..EVENTS {
            if text.len() >= BYTES {
                break;
            }
            let event =
                match tokio::time::timeout_at(deadline, events.recv()).await {
                    Ok(Some(event)) => event,
                    _ => break,
                };
            self.received += 1;
            match event {
                ModelEvent::Text(next) if text.len() + next.len() <= BYTES => {
                    text.push_str(&next);
                }
                boundary => {
                    self.pending = Some(boundary);
                    break;
                }
            }
        }
        Some(ModelEvent::Text(text))
    }
    pub(crate) fn report(&self) {
        tracing::debug!(
            target: "magumu_perf",
            received = self.received,
            delivered = self.delivered,
            max_batch_events = EVENTS,
            max_batch_bytes = BYTES,
            "model_event_batches"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn burst_keeps_unicode_and_boundary_order_with_bounded_batches() {
        let (tx, mut rx) = mpsc::channel(32);
        let producer = tokio::spawn(async move {
            for i in 0..1500 {
                tx.send(ModelEvent::Text(format!("中文_{i:04}\n")))
                    .await
                    .unwrap();
                if i == 700 {
                    tx.send(ModelEvent::Usage {
                        input: 3,
                        output: 4,
                    })
                    .await
                    .unwrap();
                }
            }
            tx.send(ModelEvent::Finished).await.unwrap();
        });
        let mut batch = TextBatch::default();
        let mut text = String::new();
        let mut calls = 0;
        let mut usage = false;
        let mut finished = false;
        while let Some(event) = batch.recv(&mut rx).await {
            calls += 1;
            match event {
                ModelEvent::Text(delta) => {
                    assert!(!finished);
                    assert!(delta.len() <= BYTES);
                    text.push_str(&delta);
                }
                ModelEvent::Usage { .. } => {
                    assert_eq!(text.lines().count(), 701);
                    usage = true;
                }
                ModelEvent::Finished => finished = true,
                _ => panic!("unexpected event"),
            }
        }
        producer.await.unwrap();
        assert!(usage && finished);
        assert_eq!(
            text,
            (0..1500)
                .map(|i| format!("中文_{i:04}\n"))
                .collect::<String>()
        );
        assert!(calls < 60, "observed calls={calls}");
    }

    #[tokio::test]
    async fn eof_preserves_received_partial_text_without_duplicate_flush() {
        let (tx, mut rx) = mpsc::channel(32);
        tx.send(ModelEvent::Text("partial".into())).await.unwrap();
        drop(tx);
        let mut batch = TextBatch::default();
        assert!(matches!(batch.recv(&mut rx).await,
            Some(ModelEvent::Text(s)) if s == "partial"));
        assert!(batch.recv(&mut rx).await.is_none());
    }
}
