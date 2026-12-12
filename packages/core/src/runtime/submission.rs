//! 只转交 cutover 同步提交段；协调器取回所有权后再推进生命周期任务。
use super::{DiscoveryChange, driver::Driver, protocol::Command};
use crate::{DiscoveryCommit, Publication, PublicationDomain, Result};
use std::sync::{Arc, Mutex};

impl Driver {
    pub(super) async fn dispatch(mut self, command: Command) -> Self {
        let Command::Cutover(revision, changes, reply) = command else {
            self.command(command);
            return self;
        };
        let domain =
            Publication::submission_domain(&self.publications(&changes));
        let result = match domain {
            Err(error) => Err(error),
            Ok(None) => self.cutover(revision, changes),
            Ok(Some(domain)) => {
                let (driver, result) =
                    self.submit(domain, revision, changes).await;
                self = driver;
                result
            }
        };
        let _ = reply.send(result);
        self
    }

    pub(super) async fn submit(
        self,
        domain: PublicationDomain,
        revision: u64,
        changes: Vec<DiscoveryChange>,
    ) -> (Self, Result<DiscoveryCommit>) {
        // 关闭泵会丢弃尚未执行的闭包，但托管对象仍由控制域持有。
        // 回调panic在发布参与者内转为结构化错误，协调器继续负责在途清理。
        let transfer = Arc::new(Mutex::new(Some(self)));
        let submitted = transfer.clone();
        let outcome = domain
            .execute(move || {
                let mut transfer =
                    submitted.lock().expect("publication transfer");
                let driver = transfer.as_mut().expect("transferred driver");
                driver.cutover(revision, changes)
            })
            .await;
        let driver = transfer
            .lock()
            .expect("publication transfer")
            .take()
            .expect("returned driver");
        let result = outcome.and_then(|result| result);
        (driver, result)
    }
}
