//! 排队名额与等待者独立计数；取出命令即释放排队名额。
use crate::{Error, Result};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Clone)]
pub(crate) struct Admission {
    queue: Arc<Semaphore>,
    waiters: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    max_bytes: usize,
}
impl Admission {
    pub(crate) fn new(queue: usize, waiters: usize, max_bytes: usize) -> Self {
        Self {
            queue: Arc::new(Semaphore::new(queue)),
            waiters: Arc::new(Semaphore::new(waiters)),
            bytes: Arc::new(Semaphore::new(max_bytes)),
            max_bytes,
        }
    }
    pub(crate) async fn enter(&self, bytes: usize) -> Result<QueueReservation> {
        if bytes > self.max_bytes {
            return Err(Error::PayloadTooLarge);
        }
        let bytes = u32::try_from(bytes).map_err(|_| Error::PayloadTooLarge)?;
        if let (Ok(item), Ok(bytes)) = (
            self.queue.clone().try_acquire_owned(),
            self.bytes.clone().try_acquire_many_owned(bytes),
        ) {
            return Ok(QueueReservation {
                _item: item,
                _bytes: bytes,
            });
        }
        if self.queue.is_closed() {
            return Err(Error::Closed);
        }
        let _waiter =
            self.waiters.clone().try_acquire_owned().map_err(|error| {
                match error {
                    tokio::sync::TryAcquireError::Closed => Error::Closed,
                    tokio::sync::TryAcquireError::NoPermits => Error::Busy,
                }
            })?;
        let item = self
            .queue
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Closed)?;
        let bytes = self
            .bytes
            .clone()
            .acquire_many_owned(bytes)
            .await
            .map_err(|_| Error::Closed)?;
        Ok(QueueReservation {
            _item: item,
            _bytes: bytes,
        })
    }
    pub(crate) fn close(&self) {
        self.queue.close();
        self.waiters.close();
        self.bytes.close();
    }
}

pub(crate) struct QueueReservation {
    _item: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}
pub(crate) type QueuePermit = Option<QueueReservation>;
#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;

pub(crate) fn value_bytes(value: &crate::Value, depth: usize) -> Result<usize> {
    use crate::Value;
    if depth > 64 {
        return Err(Error::PayloadTooLarge);
    }
    let mut bytes = std::mem::size_of::<Value>();
    let mut add = |count: usize| {
        bytes = bytes.saturating_add(count);
    };
    match value {
        Value::String(value) => add(value.capacity()),
        Value::Bytes(value) => add(value.capacity()),
        Value::List(values) => {
            add(values
                .capacity()
                .saturating_mul(std::mem::size_of::<Value>()));
            for value in values {
                add(value_bytes(value, depth + 1)?);
            }
        }
        Value::Map(fields) | Value::Record { fields, .. } => {
            for (key, value) in fields {
                add(key.len());
                add(value_bytes(value, depth + 1)?);
            }
            if let Value::Record { type_name, .. } = value {
                add(type_name.capacity());
            }
        }
        Value::Variant {
            type_name,
            case,
            value,
        } => {
            add(type_name.capacity());
            add(case.capacity());
            add(value_bytes(value, depth + 1)?);
        }
        _ => {}
    }
    Ok(bytes)
}
