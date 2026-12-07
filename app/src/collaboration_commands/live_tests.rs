use super::*;
use composition_compat::GuestContext;
use magumu_run_controller::{
    AgentSettings, DemoModel, Journal, Model, Snapshot, Tools,
    collaboration::Budget, start_in_application,
};
use magumu_tui::{Bindings, components::DesktopSession};
use std::{cell::RefCell, collections::BTreeMap, time::Duration};
use tokio::time::{sleep, timeout};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
type Captured = Rc<RefCell<Option<(BufferClient, BufferClient)>>>;

// 在真实组件初始化上下文中捕获能力，随后走生产 activate 装配链。
#[derive(composition_host::Component)]
#[component(initialize = activate_fixture)]
struct LiveFixture {
    #[input]
    client: Client,
    #[input]
    captured: Captured,
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    desktop: DesktopClient,
}

#[component_interface(
    namespace = "app",
    name = "group_live_fixture",
    version = 1
)]
impl LiveFixture {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

async fn activate_fixture(
    fixture: LiveFixture,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<LiveFixture> {
    let group = fixture
        .desktop
        .attach("app.group".into(), "群协作".into())
        .await?;
    let other = fixture
        .desktop
        .attach("app.live.other".into(), "另一窗口".into())
        .await?;
    let group = BufferClient::new(group.object, owner.clone())?;
    let other = BufferClient::new(other.object, owner.clone())?;
    activate(
        CollaborationCommands {
            client: fixture.client.clone(),
            registry: fixture.registry.clone(),
            desktop: fixture.desktop.clone(),
        },
        owner,
        executor,
    )
    .await?;
    *fixture.captured.borrow_mut() = Some((group, other));
    Ok(fixture)
}

fn require(condition: bool, message: &str) -> TestResult {
    if condition {
        return Ok(());
    }
    Err(invalid(message).into())
}

async fn wait_for_text(
    buffer: &BufferClient,
    previous: u64,
    text: &str,
) -> TestResult {
    timeout(Duration::from_secs(2), async {
        for _ in 0..60 {
            if buffer.revision().await? > previous
                && buffer.text().await?.contains(text)
            {
                return Ok(());
            }
            sleep(Duration::from_millis(20)).await;
        }
        Err(invalid(format!("群正文未及时显示：{text}")).into())
    })
    .await?
}

async fn post(client: &Client, group: Id, text: &str) -> TestResult {
    client
        .command(Command::Collaborate(Action::Post {
            group,
            text: text.into(),
            blocks: vec![],
            mentions: vec![],
            reply_to: None,
        }))
        .await?;
    Ok(())
}

async fn open_group(
    control: &command_registry::CommandControlClient,
    generation: u64,
    agent: Id,
    group: Id,
) -> TestResult {
    let execution = control
        .execute(command_registry::Invocation {
            text: format!("/group {group}"),
            generation,
            window: None,
            buffer: None,
            agent: Some(agent),
        })
        .await??;
    require(
        matches!(execution, command_registry::Execution::Notice(_)),
        "群命令缺少成功通知",
    )
}

#[tokio::test(flavor = "current_thread")]
async fn live_group_preserves_focus_pauses_on_edit_and_stops_with_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temporary = tempfile::tempdir().unwrap();
            let name = temporary
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let app = Application::new();
            let mut client_cleanup = None;
            let mut desktop_cleanup = None;
            let mut scope_cleanup = None;
            let result = timeout(Duration::from_secs(10), async {
                app.start().await?;
                app.configure_execution(composition_host::ExecutionSettings {
                    workers: 1,
                    cpu_concurrency: 1,
                    ..Default::default()
                })
                .await?;
                let client = start_in_application(
                    app.clone(),
                    AgentSettings::demo(),
                    BTreeMap::from([(
                        "demo".into(),
                        Rc::new(DemoModel) as Rc<dyn Model>,
                    )]),
                    Tools::in_application(app.clone()),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .map(|started| started.client)?;
                client_cleanup = Some(client.clone());
                let agent = client
                    .command(Command::CreateAgent {
                        name: name.clone(),
                        role: "reviewer".into(),
                        model: "demo".into(),
                        workspace: temporary.path().into(),
                    })
                    .await?;
                // 禁用调度后保留真实投递与 Changed 事件，全程使用内存模型。
                client
                    .command(Command::SetAgentEnabled {
                        agent,
                        enabled: false,
                    })
                    .await?;
                desktop_cleanup = Some(
                    DesktopSession::mount(&client, Bindings::default()).await?,
                );
                let desktop = desktop_cleanup.as_ref().unwrap();
                let scope = app
                    .scope_in(
                        &desktop.owner_context(),
                        &name,
                        vec![
                            command_registry::INTERFACE.into(),
                            "ui.command_control/v3".into(),
                            "ui.desktop/v3".into(),
                        ],
                    )
                    .await?;
                scope_cleanup = Some(scope);
                let scope = scope_cleanup.as_ref().unwrap();
                let captured: Captured = Default::default();
                app.install_in::<LiveFixture>(
                    &scope.context(),
                    LiveFixtureInputs {
                        client: client.clone(),
                        captured: captured.clone(),
                    },
                )
                .await?;
                let (buffer, other) = captured
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| invalid("未捕获群能力"))?;
                let directory = command_registry::CommandDirectoryClient::new(
                    scope.require(command_registry::INTERFACE).await?,
                    scope.context(),
                )?;
                let control = command_registry::CommandControlClient::new(
                    scope.require("ui.command_control/v3").await?,
                    scope.context(),
                )?;
                let commands = directory.snapshot().await?;
                let generation = commands
                    .iter()
                    .find(|item| item.name == "/group")
                    .ok_or_else(|| invalid("群命令未注册"))?
                    .generation;
                let before = desktop.inspect().await?;
                let group_buffer = before
                    .buffers
                    .iter()
                    .find(|item| item.title == "群协作")
                    .ok_or_else(|| invalid("群 Buffer 未挂接"))?
                    .id;
                require(
                    !before.windows.iter().any(|w| w.buffer == group_buffer),
                    "初始化打开了群窗口",
                )?;
                let group = client
                    .command(Command::Collaborate(Action::Create {
                        name,
                        coordinator: agent,
                        members: vec![agent],
                        budget: Budget::default(),
                    }))
                    .await?;
                open_group(&control, generation, agent, group).await?;
                let opened = desktop.inspect().await?;
                let group_window = opened
                    .windows
                    .iter()
                    .find(|w| w.buffer == group_buffer)
                    .ok_or_else(|| invalid("显式命令未打开群窗口"))?
                    .id;
                // 用户平铺视图在组件卸载后保留，临时浮窗由owner回收。
                buffer.open(false).await?;
                let other_window = other.open(true).await?;
                let focused = desktop.inspect().await?;
                require(
                    focused.focused == Some(other_window),
                    "另一窗口未获得焦点",
                )?;
                let identity = focused
                    .windows
                    .iter()
                    .find(|w| w.id == other_window)
                    .ok_or_else(|| invalid("另一窗口不存在"))?
                    .buffer;
                let revision = buffer.revision().await?;
                post(&client, group, "首条后台实时消息").await?;
                wait_for_text(&buffer, revision, "首条后台实时消息").await?;
                let updated = desktop.inspect().await?;
                require(
                    updated.focused == focused.focused
                        && updated.active == focused.active,
                    "后台刷新改变焦点或 Tab",
                )?;
                require(
                    updated
                        .windows
                        .iter()
                        .any(|w| w.id == other_window && w.buffer == identity),
                    "后台刷新替换原窗口 Buffer",
                )?;
                require(
                    updated.windows.iter().any(|w| {
                        w.id == group_window && w.buffer == group_buffer
                    }),
                    "后台刷新替换群窗口",
                )?;
                require(
                    updated.buffers.iter().any(|b| {
                        b.id == group_buffer
                            && b.text.contains("首条后台实时消息")
                    }),
                    "真实桌面未显示消息",
                )?;

                let edited = buffer
                    .edit(buffer.revision().await?, "用户编辑".into())
                    .await?;
                post(&client, group, "编辑后的后台消息").await?;
                sleep(Duration::from_millis(150)).await;
                require(
                    buffer.revision().await? == edited
                        && buffer.text().await? == "用户编辑",
                    "后台刷新覆盖用户编辑",
                )?;
                open_group(&control, generation, agent, group).await?;
                require(
                    !buffer.text().await?.contains("用户编辑"),
                    &format!(
                        "显式打开未恢复群正文：{:?}",
                        buffer.text().await?
                    ),
                )?;
                let revision = buffer.revision().await?;
                post(&client, group, "重新打开后的实时消息").await?;
                wait_for_text(&buffer, revision, "重新打开后的实时消息")
                    .await?;
                let final_text = buffer.text().await?;

                // 从业务调用之外关闭所属 Scope，等待 watcher 清理后继续发消息。
                let scope = scope_cleanup.take().unwrap();
                timeout(Duration::from_secs(2), scope.close()).await??;
                let detached = desktop.inspect().await?;
                let detached_buffer = detached
                    .buffers
                    .iter()
                    .find(|buffer| buffer.id == group_buffer)
                    .ok_or_else(|| invalid("卸载后未保留原群Buffer"))?;
                let final_revision = detached_buffer.revision;
                require(
                    detached_buffer.text == final_text,
                    "卸载改变最后一次有效正文",
                )?;
                post(&client, group, "卸载后的消息").await?;
                sleep(Duration::from_millis(150)).await;
                let unloaded = desktop.inspect().await?;
                require(
                    unloaded.buffers.iter().any(|b| {
                        b.id == group_buffer
                            && b.revision == final_revision
                            && b.text == final_text
                    }),
                    "卸载后群正文仍被后台更新",
                )?;
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            .await;

            // 先保存业务结果，再逐项回收；失败路径也归还全部受管资源。
            let scope_closed = match scope_cleanup {
                Some(scope) => {
                    Some(timeout(Duration::from_secs(2), scope.close()).await)
                }
                None => None,
            };
            let desktop_closed = match desktop_cleanup {
                Some(desktop) => {
                    Some(timeout(Duration::from_secs(2), desktop.close()).await)
                }
                None => None,
            };
            let client_closed = match client_cleanup {
                Some(client) => Some(
                    timeout(Duration::from_secs(2), client.shutdown()).await,
                ),
                None => None,
            };
            let app_closed =
                timeout(Duration::from_secs(2), app.shutdown()).await;
            let endpoints = app.executor().live_endpoints();
            assert!(
                matches!(scope_closed, None | Some(Ok(Ok(())))),
                "{scope_closed:?}"
            );
            assert!(
                matches!(desktop_closed, None | Some(Ok(Ok(())))),
                "{desktop_closed:?}"
            );
            assert!(
                matches!(client_closed, None | Some(Ok(Ok(())))),
                "{client_closed:?}"
            );
            assert!(matches!(app_closed, Ok(Ok(()))), "{app_closed:?}");
            assert_eq!(endpoints, 0);
            assert!(matches!(result, Ok(Ok(()))), "{result:?}");
        })
        .await;
}
