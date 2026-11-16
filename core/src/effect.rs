use crate::{Context, Result};
use std::{future::Future, pin::Pin};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One-shot inverse. Normal disposal always awaits it; no async work in Drop.
pub struct Undo(Box<dyn FnOnce(Context) -> BoxFuture<'static, Result<()>> + Send>);
impl Undo {
    pub fn new<F, Fut>(inverse: F) -> Self
    where
        F: FnOnce(Context) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self(Box::new(move |ctx| Box::pin(inverse(ctx))))
    }
    pub fn noop() -> Self {
        Self::new(|_| async { Ok(()) })
    }
    pub(crate) async fn run(self, ctx: Context) -> Result<()> {
        (self.0)(ctx).await
    }
}

/// A successful operation must hand ownership of its inverse to the runtime.
pub struct Effect<T> {
    pub value: T,
    pub undo: Undo,
}
impl<T> Effect<T> {
    pub fn new(value: T, undo: Undo) -> Self {
        Self { value, undo }
    }
    pub fn read(value: T) -> Self {
        Self::new(value, Undo::noop())
    }
}

/// Iterator boundary: even the final step may install a resource.
pub enum Step {
    Continue(Undo),
    Done(Undo),
}
impl Step {
    pub fn done() -> Self {
        Self::Done(Undo::noop())
    }
    pub(crate) fn split(self) -> (bool, Undo) {
        match self {
            Self::Continue(undo) => (false, undo),
            Self::Done(undo) => (true, undo),
        }
    }
}

pub(crate) struct Receipt {
    pub id: u64,
    pub label: String,
    pub undo: Undo,
}
