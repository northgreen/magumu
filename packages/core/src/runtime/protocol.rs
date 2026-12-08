//! Runtime门面与单写者之间的内部消息；Event只报告已经发生的异步事实
//!
//! 接受的Command拥有工作和回复；租约等所有权必须随回复传递以覆盖等待取消
use crate::{
    BindingId, Component, Context, Effect, FiberId, Result, Snapshot, Step,
    View,
    coeffect::{Policy, Value},
    effect::BoxFuture,
    key::ErasedKey,
    module::Activation,
};
use tokio::sync::oneshot;

pub(crate) type Reply<T> = oneshot::Sender<Result<T>>;
pub(crate) type Invoke = Box<
    dyn FnOnce(
            Value,
            Option<Policy>,
        ) -> BoxFuture<'static, Result<Effect<Value>>>
        + Send,
>;

pub(crate) enum Command {
    DiscoveryRevision(Reply<u64>),
    Providers(Vec<crate::ServiceKey>, View, Reply<Vec<Option<BindingId>>>),
    Cutover(
        u64,
        Vec<super::DiscoveryChange>,
        Reply<super::DiscoveryCommit>,
    ),
    Insert {
        component: Component,
        parent: Option<BindingId>,
        view: View,
        reply: Reply<FiberId>,
    },
    Retire(FiberId, Reply<()>),
    RetireChild(BindingId, FiberId, bool, Reply<()>),
    Discard(FiberId),
    Provider(crate::key::ErasedKey, crate::View, Reply<Option<BindingId>>),
    Remove(FiberId, Reply<()>),
    Snapshot(Reply<Snapshot>),
    Settle(Reply<Snapshot>),
    Shutdown(Reply<Snapshot>),
    Pin(BindingId, bool, Reply<crate::CallLease>),
    ServiceOwner(BindingId, ErasedKey, bool, Reply<crate::ActivationOwner>),
    OptionalServiceOwner(
        BindingId,
        ErasedKey,
        bool,
        Reply<Option<crate::ActivationOwner>>,
    ),
    Unpin(BindingId),
    Provide(BindingId, ErasedKey, Value, Reply<()>),
    Withdraw(BindingId, ErasedKey, Reply<()>),
    Call {
        who: BindingId,
        key: Option<ErasedKey>,
        invoke: Invoke,
        cleanup: bool,
        label: String,
        reply: Reply<Value>,
    },
}

pub(crate) enum Event {
    Step(BindingId, Result<(Box<dyn Activation>, Step)>),
    Call(BindingId, String, Result<Effect<Value>>, Reply<Value>),
    Undo(BindingId, String, Result<()>),
}

pub(crate) fn context(
    runtime: &super::Runtime,
    who: BindingId,
    view: View,
    cleanup: bool,
) -> Context {
    Context {
        runtime: runtime.clone(),
        who,
        view,
        cleanup,
    }
}
