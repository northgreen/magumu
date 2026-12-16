//! 单次策略确认屏障；真实存储调用始终经过原 Application。
use super::*;
use composition_compat::{ExportObject, GuestContext, component_interface};

#[derive(Clone, Copy)]
/// 仅供私有测试选择的策略确认切点。
pub(super) enum Cut {
    Prepared,
    ToolReceipts,
}

/// 仅供本组私有测试使用的持久释放门。
pub(super) struct Gate {
    path: std::path::PathBuf,
    pub(super) cut: Cut,
    pub(super) prefix: String,
    pub(super) fired: Cell<bool>,
    pub(super) hits: Cell<usize>,
    pub(super) writes: Cell<usize>,
    pub(super) entered: Notify,
    pub(super) release: CancellationToken,
}
impl Gate {
    /// 创建尚未命中的私有测试门。
    pub(super) fn new(
        path: std::path::PathBuf,
        cut: Cut,
        prefix: String,
    ) -> Rc<Self> {
        Rc::new(Self {
            path,
            cut,
            prefix,
            fired: Cell::new(false),
            hits: Cell::new(0),
            writes: Cell::new(0),
            entered: Notify::new(),
            release: CancellationToken::new(),
        })
    }

    fn matches(&self, snapshot: &Snapshot) -> bool {
        if self.fired.get() || snapshot.runs.len() != 1 {
            return false;
        }
        let run = snapshot.runs.values().next().unwrap();
        if run.requests.len() != 1 {
            return false;
        }
        let session = snapshot.agents[&run.agent].session;
        let messages = &snapshot.sessions[&session].messages;
        match self.cut {
            Cut::Prepared => {
                run.requests[0].failure.is_none()
                    && run.requests[0].finish.is_none()
                    && messages.iter().all(|m| m.role != "assistant")
            }
            Cut::ToolReceipts => {
                let expected = model::calls(&self.prefix);
                let assistant = messages.iter().any(|m| {
                    m.role == "assistant"
                        && m.run == Some(run.id)
                        && m.content == format!("{}部分正文", self.prefix)
                        && m.calls == expected
                        && m.replay == Some(model::replay(&self.prefix))
                });
                assistant
                    && expected.iter().all(|call| {
                        messages
                            .iter()
                            .filter(|m| {
                                m.role == "tool"
                                    && m.run == Some(run.id)
                                    && m.call_id.as_deref()
                                        == Some(call.id.as_str())
                            })
                            .count()
                            == 1
                    })
                    && snapshot
                        .tools
                        .iter()
                        .filter(|tool| {
                            tool.run == run.id
                                && expected.iter().any(|c| c.id == tool.id)
                                && tool.error == Some(Error::RequestInterrupted)
                        })
                        .count()
                        == 2
            }
        }
    }
}

#[derive(composition_host::Component)]
#[component(contracts=vec![super::contract()],exports=export_policy)]
struct Policy {
    #[input]
    app: Application,
    #[input]
    gate: Rc<Gate>,
}

#[component_interface(namespace = "agent", name = "journal", version = 3)]
impl Policy {
    /// 私有测试策略：同步真实存储并关闭调用域后才持有确认。
    pub async fn append(
        &self,
        snapshot: Snapshot,
        message_bases: Option<BTreeMap<String, usize>>,
    ) -> composition_compat::Result<Result<()>> {
        let scope = self
            .app
            .scope("journal-interruption.storage", vec![super::STORAGE.into()])
            .await?;
        self.gate.writes.set(self.gate.writes.get() + 1);
        let result =
            super::append_storage(&scope.context(), snapshot, message_bases)
                .await;
        scope.close().await?;
        if let Err(error) = result {
            return Ok(Err(error));
        }
        if self.gate.fired.get() {
            return Ok(Ok(()));
        }
        let durable = match Journal::read_latest(&self.gate.path) {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error)),
        };
        if !self.gate.matches(&durable) {
            return Ok(Ok(()));
        }
        self.gate.fired.set(true);
        self.gate.hits.set(self.gate.hits.get() + 1);
        self.gate.entered.notify_one();
        self.gate.release.cancelled().await;
        Ok(match self.gate.cut {
            Cut::Prepared => Ok(()),
            Cut::ToolReceipts => {
                Err(Error::Io(format!("{}策略业务确认失败", self.gate.prefix,)))
            }
        })
    }
}

fn export_policy(
    instance: Rc<Policy>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    Ok(vec![instance.export(&executor, owner)?])
}

/// 私有测试装配；此时稳定存储尚未安装，执行时才取得调用域。
pub(super) async fn install(app: &Application, gate: Rc<Gate>) -> Result<()> {
    app.install::<Policy>(PolicyInputs {
        app: app.clone(),
        gate,
    })
    .await
    .map_err(|e| Error::Protocol(e.to_string()))?;
    Ok(())
}
