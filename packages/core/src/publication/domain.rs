//! 本地发布域只调度同步提交；线程亲和状态及其回调始终留在登记线程。
use std::{cell::RefCell, rc::Rc, thread::ThreadId};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

type Submission = Box<dyn FnOnce() + Send>;
thread_local! {
    static CURRENT: RefCell<Option<PublicationDomain>> = const {
        RefCell::new(None)
    };
}

/// 可发送的同步发布调度身份；本地状态由安装它的 LocalSet 持有。
#[derive(Clone)]
pub struct PublicationDomain {
    thread: ThreadId,
    sender: mpsc::UnboundedSender<Submission>,
}

/// 发布域的线程本地登记与独立提交泵；应保持至 UI 资源全部退役。
///
/// 必须在 LocalSet 内安装和释放。释放会取消尚未执行的提交并唤醒协调器。
/// 提交执行期间没有 await，因而释放与提交在同一线程顺序发生。
pub struct LocalPublicationDomain {
    domain: PublicationDomain,
    previous: Option<PublicationDomain>,
    pump: JoinHandle<()>,
    receiver: Rc<RefCell<mpsc::UnboundedReceiver<Submission>>>,
}

impl PublicationDomain {
    /// 在当前 LocalSet 登记发布域并启动独立的同步提交泵。
    ///
    /// 缺少 LocalSet 时 panic。登记期间 stage_local 自动捕获此域。
    /// 嵌套登记必须按安装的逆序释放，以恢复外层登记。
    pub fn install_local() -> LocalPublicationDomain {
        let (sender, receiver) = mpsc::unbounded_channel::<Submission>();
        let receiver = Rc::new(RefCell::new(receiver));
        let domain = Self {
            thread: std::thread::current().id(),
            sender,
        };
        let inbox = receiver.clone();
        let pump = tokio::task::spawn_local(async move {
            while let Some(submission) =
                std::future::poll_fn(|cx| inbox.borrow_mut().poll_recv(cx))
                    .await
            {
                submission();
            }
        });
        let previous =
            CURRENT.with_borrow_mut(|current| current.replace(domain.clone()));
        LocalPublicationDomain {
            domain,
            previous,
            pump,
            receiver,
        }
    }

    pub(super) fn current() -> Option<Self> {
        CURRENT.with_borrow(Clone::clone)
    }

    pub(crate) fn thread(&self) -> ThreadId {
        self.thread
    }

    pub(crate) fn same_domain(&self, other: &Self) -> bool {
        self.sender.same_channel(&other.sender)
    }

    pub(crate) async fn execute<R: Send + 'static>(
        &self,
        submission: impl FnOnce() -> R + Send + 'static,
    ) -> crate::Result<R> {
        let (reply, response) = oneshot::channel();
        self.sender
            .send(Box::new(move || {
                let result = submission();
                let _ = reply.send(result);
            }))
            .map_err(|_| crate::Error::InvalidDiscoveryBatch)?;
        response
            .await
            .map_err(|_| crate::Error::InvalidDiscoveryBatch)
    }
}

impl LocalPublicationDomain {
    /// 返回可跨线程传递的发布域身份；提交入口由 core 协调器持有。
    pub fn domain(&self) -> PublicationDomain {
        self.domain.clone()
    }
}

impl Drop for LocalPublicationDomain {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|current| {
            if current
                .as_ref()
                .is_some_and(|domain| domain.same_domain(&self.domain))
            {
                *current = self.previous.take();
            }
        });
        let mut receiver = self.receiver.borrow_mut();
        receiver.close();
        while receiver.try_recv().is_ok() {}
        self.pump.abort();
    }
}
