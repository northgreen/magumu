//! 宿主启动准备的调度许可；Actor 保持命令、检查点及关闭服务。
use super::{
    ActorClient, Engine, Input, PreparedHost, StartedSession, prepare_host,
    run_host,
};
use crate::*;
use tokio::sync::oneshot;

/// 宿主持有的一次性启动许可，准备成功后显式释放。
///
/// 丢弃许可会保留暂停状态，宿主沿原 Application 关闭流程收尾。
/// 许可只影响当前 Coordinator 的调度，恢复快照继续保留原始任务。
#[must_use = "启动准备成功后调用 release，失败时关闭宿主"]
pub struct StartupHold {
    client: ActorClient,
}

impl StartupHold {
    /// 允许任务、邮件和审查进入调度，并等待既有检查点确认。
    ///
    /// 关闭或持久化失败沿用明确错误；消费许可后保持正常调度语义。
    pub async fn release(self) -> Result<()> {
        self.client.wait_ready().await?;
        crate::capability::service::snapshot(&self.client.application())
            .await?;
        let (reply, receiver) = oneshot::channel();
        self.client
            .tx
            .send(Input::ReleaseStartup(reply))
            .await
            .map_err(|_| Error::Interrupted)?;
        receiver.await.map_err(|_| Error::Interrupted)?
    }
}

/// 在已有 Application 内暂停调度启动，供宿主完成模块与模型恢复。
///
/// 管理命令、目录、快照及检查点在准备期间正常服务。宿主完成初始
/// Agent 准备后释放许可；准备失败时关闭 Application。知识库由宿主
/// 显式传入，普通 start 系列入口继续在内部服务就绪后直接调度。
pub fn start_for_initialization(
    application: Application,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    journal: Journal,
    snapshot: Snapshot,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
) -> Result<(StartedSession, StartupHold)> {
    let host = prepare_host(
        application.clone(),
        false,
        config,
        models,
        tools,
        snapshot.into(),
        knowledge,
    )?;
    Ok(spawn_held_host(application, host, journal))
}

/// 暂停调度启动，并以 Journal 已提交的消息前缀构造首个检查点。
pub fn start_recovered_for_initialization(
    application: Application,
    config: AgentSettings,
    models: Models,
    tools: Tools,
    startup: JournalStartup,
    knowledge: Option<crate::knowledge::KnowledgeRuntime>,
) -> Result<(StartedSession, StartupHold)> {
    let (journal, snapshot, retained_runs) = startup.into_parts();
    let durable_heads = journal.path().map(|_| {
        let messages = crate::btw_persistence::message_heads(&snapshot, None);
        let sources = messages
            .keys()
            .map(|id| (*id, snapshot.sessions[id].recovery.sources.len()))
            .collect();
        (messages, sources)
    });
    let mut host = prepare_host(
        application.clone(),
        false,
        config,
        models,
        tools,
        snapshot_export::ExportCapture {
            snapshot,
            retained_runs,
        },
        knowledge,
    )?;
    if let Some((messages, sources)) = durable_heads {
        host.engine.queued_message_bases = Some(messages);
        host.engine.queued_source_heads = sources;
    }
    Ok(spawn_held_host(application, host, journal))
}

fn spawn_held_host(
    application: Application,
    mut host: PreparedHost,
    journal: Journal,
) -> (StartedSession, StartupHold) {
    host.engine.startup_held = true;
    let client = host.client.clone();
    let hold = StartupHold {
        client: client.clone(),
    };
    tokio::task::spawn_local(run_host(application, host, journal));
    (StartedSession::new(client), hold)
}

impl Engine {
    pub(super) fn release_startup(
        &mut self,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let result = if self.stopping
            || self.client.application().cancellation().is_cancelled()
        {
            Err(Error::Interrupted)
        } else if let Some(error) = &self.storage_error {
            Err(error.clone())
        } else {
            self.startup_held = false;
            Ok(())
        };
        self.confirm(reply, result);
    }
}
