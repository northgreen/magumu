//! 可信群命令与受管自有视图；显式打开后随业务事件更新。
mod live;
#[cfg(test)]
mod live_tests;
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_collaboration::CollaborationStateExt;
use magumu_run_controller::TaskSnapshotExt;
use magumu_run_controller::{
    Application,
    collaboration::{Action, Group, GroupMessage, State},
};
use magumu_session_api::command_syntax::{
    ArgumentKind, ArgumentSpec, CommandSyntax, Route,
};
use magumu_session_api::{Client, Command, ContentBlock, Error, Id, Result};
use magumu_tui::components::{BufferClient, DesktopClient, command_registry};
use std::{fmt::Write, rc::Rc};

const PAGE_BYTES: usize = 64 * 1024;
const RECENT_MESSAGES: usize = 64;
const MORE: &str = "\n尚有更多内容；使用 /group ID 查看单群最近64条消息。\n";

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct CollaborationCommands {
    #[input]
    client: Client,
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    desktop: DesktopClient,
}

#[component_interface(
    namespace = "app",
    name = "collaboration_commands",
    version = 1
)]
impl CollaborationCommands {
    /// 群命令已挂接到所属生命周期。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

struct Handler {
    client: Client,
    buffer: BufferClient,
    view: tokio::sync::Mutex<live::View>,
}

enum Request {
    List,
    Show(Id),
    Execute(Action),
}

fn invalid(message: impl ToString) -> Error {
    Error::InvalidArguments(message.to_string())
}

fn parse_request(text: &str) -> Result<Request> {
    let tail = text
        .strip_prefix("/group")
        .ok_or_else(|| invalid("请输入 /group"))?;
    if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
        return Err(invalid("/group 后须为空白或命令结束"));
    }
    let tail = tail.trim();
    if tail.is_empty() {
        return Ok(Request::List);
    }
    if tail.bytes().all(|byte| byte.is_ascii_digit()) {
        let id: Id = tail.parse().map_err(invalid)?;
        if id == 0 {
            return Err(invalid("群 ID 须为正十进制整数"));
        }
        return Ok(Request::Show(id));
    }
    let value = composition_config::strict::parse(tail).map_err(invalid)?;
    serde_json::from_value(value)
        .map(Request::Execute)
        .map_err(invalid)
}

fn action_group(action: &Action) -> Option<Id> {
    match action {
        Action::Create { .. } => None,
        Action::UpsertMember { group, .. }
        | Action::RemoveMember { group, .. }
        | Action::SetMemberGroup { group, .. }
        | Action::Pause { group, .. }
        | Action::Post { group, .. }
        | Action::Read { group, .. }
        | Action::Acknowledge { group, .. } => Some(*group),
        Action::Route { group, .. }
        | Action::SetAutomaticRoles { group, .. }
        | Action::Retry { group, .. }
        | Action::CreateTask { group, .. }
        | Action::ControlTask { group, .. } => Some(*group),
    }
}

/// 分块格式化限制页面大小，原始持久正文保持完整。
struct Page {
    text: String,
    more: bool,
    full: bool,
}
impl Page {
    fn new() -> Self {
        Self {
            text: String::new(),
            more: false,
            full: false,
        }
    }
    fn finish(mut self) -> String {
        if self.more {
            self.text.push_str(MORE);
        }
        self.text
    }
}
impl std::fmt::Write for Page {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.full {
            return Err(std::fmt::Error);
        }
        let available = PAGE_BYTES - MORE.len() - self.text.len();
        let mut end = available.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&text[..end]);
        if end < text.len() {
            self.more = true;
            self.full = true;
            return Err(std::fmt::Error);
        }
        Ok(())
    }
}

fn format_group(page: &mut Page, group: &Group) {
    let _ = writeln!(
        page,
        "群 {}：{} revision={}",
        group.id, group.name, group.revision
    );
    let _ = writeln!(
        page,
        "coordinator={} paused={} budget={:?}",
        group.coordinator, group.paused, group.budget
    );
    for member in &group.members {
        if page.full {
            break;
        }
        let _ = writeln!(
            page,
            "成员 {} manager={} explicit={} automatic={} interests={:?}",
            member.agent,
            member.manager,
            member.explicit,
            member.automatic,
            member.interests
        );
    }
    for source in &group.automatic_sources {
        if page.full {
            break;
        }
        let _ = writeln!(page, "参与来源：{source:?}");
    }
    for rule in &group.automatic_rules {
        if page.full {
            break;
        }
        let _ = writeln!(page, "角色兴趣：{} {:?}", rule.role, rule.interests);
    }
}

/// 路由决定贴在原消息旁，双修订和真实来源保持可核对。
fn format_routes(page: &mut Page, state: &State, message: &GroupMessage) {
    let mut revision = 0;
    for route in state.routes.iter().filter(|route| {
        route.group == message.group && route.message == message.id
    }) {
        revision = route.routing_revision + 1;
        if page.full {
            break;
        }
        let _ = writeln!(
            page,
            "路由 {} 来源={:?} 群修订={} 接收者={:?}",
            route.routing_revision,
            route.source,
            route.revision,
            route.recipients,
        );
    }
    let _ = writeln!(page, "当前消息路由修订：{revision}");
}

fn format_delivery(page: &mut Page, message: &GroupMessage) {
    if message.deliveries.is_empty() {
        let _ = writeln!(page, "接收者：无");
    }
    for delivery in &message.deliveries {
        if page.full {
            break;
        }
        let _ = writeln!(
            page,
            "接收者 {} session={} input={} {:?}",
            delivery.agent, delivery.session, delivery.input, delivery.state
        );
    }
}

fn format_message(page: &mut Page, message: &GroupMessage) {
    let _ = writeln!(page, "消息 {} author={:?}", message.id, message.author);
    let _ = writeln!(
        page,
        "reply={:?} root={} hops={}",
        message.reply_to, message.root, message.hops
    );
    format_delivery(page, message);
    let _ = writeln!(page, "附件数量：{}", message.blocks.len());
    for block in &message.blocks {
        if page.full {
            break;
        }
        let kind = match block {
            ContentBlock::Text { .. } => "text",
            ContentBlock::Image { .. } => "image",
        };
        let _ = writeln!(page, "附件类型：{kind}");
    }
    let _ = writeln!(page, "正文：\n{}\n", message.text);
}

fn format_page(state: &State, selected: Option<Id>) -> Result<String> {
    if let Some(id) = selected {
        let group = state.group(id).map_err(Error::Collaboration)?;
        let mut page = Page::new();
        format_group(&mut page, group);
        let mut messages = state
            .messages
            .iter()
            .rev()
            .filter(|message| message.group == id);
        let mut recent: Vec<_> =
            messages.by_ref().take(RECENT_MESSAGES).collect();
        page.more |= messages.next().is_some();
        recent.reverse();
        for message in recent {
            if page.full {
                break;
            }
            format_message(&mut page, message);
            format_routes(&mut page, state, message);
        }
        return Ok(page.finish());
    }
    let mut page = Page::new();
    let _ = writeln!(
        page,
        "群目录：{}；使用 /group ID 查看正文",
        state.groups.len()
    );
    for group in &state.groups {
        if page.full {
            break;
        }
        format_group(&mut page, group);
        if let Some(latest) = state
            .messages
            .iter()
            .rev()
            .find(|message| message.group == group.id)
        {
            let _ = writeln!(page, "最新消息 {}", latest.id);
            format_delivery(&mut page, latest);
        } else {
            let _ = writeln!(page, "最新消息：无");
        }
    }
    Ok(page.finish())
}

async fn refresh(
    handler: &Handler,
    selected: Option<Id>,
) -> composition_compat::Result<Result<()>> {
    let mut view = handler.view.lock().await;
    let snapshot = match handler.client.snapshot().await {
        Ok(snapshot) => snapshot,
        Err(error) => return Ok(Err(error)),
    };
    let text = match render_snapshot(&snapshot, selected) {
        Ok(text) => text,
        Err(error) => return Ok(Err(error)),
    };
    let revision = handler.buffer.revision().await?;
    let revision = handler.buffer.update(revision, text.clone()).await?;
    handler.buffer.open(true).await?;
    view.selected = Some(selected);
    view.revision = Some(revision);
    view.text = text;
    Ok(Ok(()))
}

fn render_snapshot(
    snapshot: &magumu_run_controller::Snapshot,
    selected: Option<Id>,
) -> Result<String> {
    let text = format_page(&snapshot.collaboration, selected)?;
    let mut page = Page::new();
    let _ = page.write_str(&text);
    for link in snapshot
        .collaboration
        .tasks
        .iter()
        .filter(|link| selected.is_none_or(|group| link.group == group))
        .take(64)
    {
        if let Some(task) = snapshot.tasks.get(&link.task) {
            let _ = writeln!(
                page,
                "Task {} 群={} 来源消息={} revision={} lease={} 状态={:?}\n目标：{}\n验收：{}\n预算：{:?}\n审查：{:?}\n",
                task.id,
                link.group,
                link.source,
                task.revision,
                task.lease,
                task.state,
                task.title,
                task.acceptance,
                task.budget,
                snapshot.task_metadata(task.id),
            );
        }
        if page.full {
            break;
        }
    }
    Ok(page.finish())
}

#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 执行可信管理操作，等待持久确认后更新视图。
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        let request = match parse_request(&request.text) {
            Ok(request) => request,
            Err(error) => return Ok(Err(error)),
        };
        let (selected, notice) = match request {
            Request::List => (None, "群目录已更新".into()),
            Request::Show(id) => (Some(id), format!("群 {id} 已更新")),
            Request::Execute(action) => {
                let group = action_group(&action);
                let id = match self
                    .client
                    .command(Command::Collaborate(action))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => return Ok(Err(error)),
                };
                (Some(group.unwrap_or(id)), format!("群操作已确认 id={id}"))
            }
        };
        if let Err(error) = refresh(self, selected).await? {
            return Ok(Err(error));
        }
        Ok(Ok(command_registry::Execution::Notice(notice)))
    }
}

fn command() -> magumu_tui::SlashCommand {
    let syntax = CommandSyntax {
        routes: vec![Route {
            arguments: vec![
                ArgumentSpec::required(
                    "参数",
                    ArgumentKind::RawTail { attachments: false },
                )
                .optional(),
            ],
            ..Default::default()
        }],
    };
    magumu_tui::SlashCommand {
        name: "/group".into(),
        usage: syntax.usage(),
        syntax,
        description: concat!(
            "查看群目录；/group ID查看单群；/group Action-JSON管理与发送。",
            "Action使用kind/value结构，完整示例见doc/app/COLLABORATION.md"
        )
        .into(),
        shortcut: None,
        generation: 0,
    }
}

async fn activate(
    instance: CollaborationCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<CollaborationCommands> {
    let attached = instance
        .desktop
        .attach("app.group".into(), "群协作".into())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new(Handler {
        client: instance.client.clone(),
        buffer,
        view: tokio::sync::Mutex::new(live::View::default()),
    });
    live::install(handler.clone(), &owner, &executor).await?;
    let handler = handler.export(&executor, owner)?;
    instance
        .registry
        .register(command(), ObjectRef::new(handler)?)
        .await?;
    Ok(instance)
}

/// 在所属生命周期内装配可信群命令及专用视图。
pub async fn install(
    application: &Application,
    owner: &GuestContext,
    client: Client,
) -> Result<()> {
    application
        .install_in::<CollaborationCommands>(
            owner,
            CollaborationCommandsInputs { client },
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn require(condition: bool, message: &str) -> Result<()> {
        if condition {
            return Ok(());
        }
        Err(Error::Protocol(message.into()))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn registered_group_command_opens_owned_buffer() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use magumu_run_controller::{
                    AgentSettings, DemoModel, Journal, Model, Snapshot, Tools,
                    collaboration::Budget, start_in_application,
                };
                use magumu_tui::{Bindings, components::DesktopSession};
                use std::{collections::BTreeMap, time::Duration};
                use tokio::time::timeout;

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
                let result = timeout(Duration::from_secs(7), async {
                    app.start().await?;
                    app.configure_execution(
                        composition_host::ExecutionSettings {
                            workers: 1,
                            cpu_concurrency: 1,
                            ..Default::default()
                        },
                    )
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
                    let desktop =
                        DesktopSession::mount(&client, Bindings::default())
                            .await?;
                    desktop_cleanup = Some(desktop);
                    let desktop = desktop_cleanup.as_ref().unwrap();
                    install(&app, &desktop.owner_context(), client.clone())
                        .await?;
                    let scope = app
                        .scope_root(
                            &name,
                            vec![
                                command_registry::INTERFACE.into(),
                                "ui.command_control/v3".into(),
                            ],
                        )
                        .await?;
                    scope_cleanup = Some(scope);
                    let scope = scope_cleanup.as_ref().unwrap();
                    let directory =
                        command_registry::CommandDirectoryClient::new(
                            scope.require(command_registry::INTERFACE).await?,
                            scope.context(),
                        )?;
                    let control = command_registry::CommandControlClient::new(
                        scope.require("ui.command_control/v3").await?,
                        scope.context(),
                    )?;
                    let commands = directory.snapshot().await?;
                    let spec = commands
                        .iter()
                        .find(|item| item.name == "/group")
                        .ok_or_else(|| invalid("群命令未注册"))?;
                    spec.syntax.validate().map_err(invalid)?;
                    spec.syntax.parse("/group").map_err(invalid)?;
                    spec.syntax.parse("/group 1").map_err(invalid)?;
                    let before = desktop.inspect().await?;
                    let buffer = before
                        .buffers
                        .iter()
                        .find(|buffer| buffer.title == "群协作")
                        .ok_or_else(|| invalid("群视图未挂接"))?
                        .id;
                    require(
                        !before.windows.iter().any(|w| w.buffer == buffer),
                        "初始化打开了群窗口",
                    )?;
                    let group = client
                        .command(Command::Collaborate(Action::Create {
                            name: name.clone(),
                            coordinator: agent,
                            members: vec![agent],
                            budget: Budget::default(),
                        }))
                        .await?;
                    let original = client.snapshot().await?.collaboration;
                    for text in ["/group".into(), format!("/group {group}")] {
                        let execution = control
                            .execute(command_registry::Invocation {
                                text,
                                generation: spec.generation,
                                window: None,
                                buffer: None,
                                agent: Some(agent),
                            })
                            .await??;
                        require(
                            matches!(
                                execution,
                                command_registry::Execution::Notice(_)
                            ),
                            "群命令未返回成功通知",
                        )?;
                        let shown = desktop.inspect().await?;
                        require(
                            shown.windows.iter().any(|w| w.buffer == buffer),
                            "用户命令未打开自有窗口",
                        )?;
                        require(
                            shown.buffers.iter().any(|item| {
                                item.id == buffer
                                    && item.text.contains(&name)
                                    && item
                                        .text
                                        .contains(&format!("群 {group}"))
                            }),
                            "自有正文缺少真实群身份和名称",
                        )?;
                    }
                    require(
                        client.snapshot().await?.collaboration == original,
                        "显示命令改变了群持久数据",
                    )?;
                    Ok::<(), Box<dyn std::error::Error>>(())
                })
                .await;

                // 所有业务检查先返回结果；回收全部资源后统一断言。
                let scope_closed = match scope_cleanup {
                    Some(scope) => Some(
                        timeout(Duration::from_millis(500), scope.close())
                            .await,
                    ),
                    None => None,
                };
                let desktop_closed = match desktop_cleanup {
                    Some(desktop) => Some(
                        timeout(Duration::from_millis(500), desktop.close())
                            .await,
                    ),
                    None => None,
                };
                let client_closed = match client_cleanup {
                    Some(client) => Some(
                        timeout(Duration::from_millis(500), client.shutdown())
                            .await,
                    ),
                    None => None,
                };
                let app_closed =
                    timeout(Duration::from_millis(1500), app.shutdown()).await;
                let endpoints = app.executor().live_endpoints();
                assert!(matches!(app_closed, Ok(Ok(()))), "{app_closed:?}");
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
                assert_eq!(endpoints, 0);
                assert!(matches!(result, Ok(Ok(()))), "{result:?}");
            })
            .await;
    }

    fn action_json(id: Id, text: &str) -> (String, String) {
        let create = serde_json::json!({
            "kind": "Create", "value": {
                "name": text, "coordinator": id, "members": [id],
                "budget": {"max_hops": 4, "max_deliveries": 64}
            }
        })
        .to_string();
        let post = serde_json::json!({
            "kind": "Post", "value": {
                "group": id, "text": text, "blocks": [],
                "mentions": [], "reply_to": null
            }
        })
        .to_string();
        (create, post)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4))]

        #[test]
        fn rejects_ambiguous_commands(id in 1u64..=u64::MAX) {
            let (create, _) = action_json(id, "协作");
            let duplicate = create.replacen(
                "\"kind\":", "\"kind\":\"Post\",\"kind\":", 1);
            let unknown = create.replacen(
                "{", "{\"principal\":\"User\",", 1);
            let nested = create.replacen(
                "\"coordinator\":", "\"author\":1,\"coordinator\":", 1);
            for text in [
                format!("/group {duplicate}"),
                format!("/group {unknown}"),
                format!("/group {nested}"),
                format!("/groupoo {id}"),
                "/group0".into(),
                "/group 0".into(),
            ] {
                let rejected = matches!(parse_request(&text),
                    Err(Error::InvalidArguments(_)));
                prop_assert!(rejected);
            }
        }

        #[test]
        fn parses_complete_actions(
            id in 1u64..=u64::MAX, text in ".{0,48}"
        ) {
            let (create, post) = action_json(id, &text);
            match parse_request(&format!("/group {create}")) {
                Ok(Request::Execute(Action::Create {
                    name, coordinator, members, budget,
                })) => {
                    prop_assert_eq!(name, text.clone());
                    prop_assert_eq!(coordinator, id);
                    prop_assert_eq!(members, vec![id]);
                    prop_assert_eq!(budget.max_hops, 4);
                    prop_assert_eq!(budget.max_deliveries, 64);
                }
                _ => prop_assert!(false, "Create 解析失败"),
            }
            match parse_request(&format!("/group {post}")) {
                Ok(Request::Execute(Action::Post {
                    group, text: body, blocks, mentions, reply_to,
                })) => {
                    prop_assert_eq!(group, id);
                    prop_assert_eq!(body, text);
                    prop_assert!(blocks.is_empty());
                    prop_assert!(mentions.is_empty());
                    prop_assert_eq!(reply_to, None);
                }
                _ => prop_assert!(false, "Post 解析失败"),
            }
        }

        #[test]
        fn parses_positive_decimal(id in 1u64..=u64::MAX) {
            match parse_request(&format!("/group {id}")) {
                Ok(Request::Show(actual)) => prop_assert_eq!(actual, id),
                _ => prop_assert!(false, "十进制群 ID 解析失败"),
            }
        }

        #[test]
        fn route_receipts_show_original_source_and_current_revision(
            base in 1u64..1_000_000, text in "[一-龥a-z]{1,32}",
        ) {
            use magumu_run_controller::collaboration::{
                Budget, Delivery, DeliveryState, GroupMessage,
                Mention, Principal, RoutingDecision,
            };
            use magumu_collaboration::{
                CollaborationMessagesExt, CollaborationRoutingExt,
                CollaborationStateExt,
            };
            let mut state = State::default();
            state.create(base, text.clone(), base + 1, vec![base + 2],
                Budget::default(), &Principal::User).unwrap();
            let message = GroupMessage {
                id: base + 3, group: base, author: Principal::User,
                text, blocks: vec![], reply_to: None,
                root: base + 3, hops: 0, created_ms: 0,
                deliveries: vec![Delivery {
                    agent: base + 1, session: base + 4, input: base + 5,
                    state: DeliveryState::Queued,
                }],
            };
            state.insert_post(message.clone()).unwrap();
            let source = Principal::Agent { agent: base + 1, run: base + 6 };
            let recipients = state.route_recipients(base, message.id, 0, 0,
                &[Mention::Agent { agent: base + 2 }], &source).unwrap();
            state.commit_route(RoutingDecision {
                group: base, message: message.id, source: source.clone(),
                revision: 0, routing_revision: 0, recipients, created_ms: 0,
            }, vec![Delivery {
                agent: base + 2, session: base + 7, input: base + 8,
                state: DeliveryState::Queued,
            }]).unwrap();
            let before = state.clone();
            let page = format_page(&state, Some(base)).unwrap();
            let original_label = format!("消息 {} author=User", message.id);
            let route_label = format!("来源={source:?}");
            prop_assert!(page.contains(&original_label));
            prop_assert!(page.contains(&route_label));
            prop_assert!(page.contains("当前消息路由修订：1"));
            prop_assert_eq!(state, before);
        }

        #[test]
        fn page_preserves_utf8_and_source(
            glyphs in prop::collection::vec(
                prop::sample::select(vec!['中', '文', '群', '😀', '🚀']),
                1..32,
            ),
            extra in 1usize..256,
        ) {
            let seed: String = glyphs.into_iter().collect();
            let source = seed.repeat(PAGE_BYTES / seed.len() + extra);
            let original = source.clone();
            let mut page = Page::new();
            prop_assert!(page.write_str(&source).is_err());
            prop_assert!(page.write_str("追加").is_err());
            let output = page.finish();
            prop_assert!(output.len() <= PAGE_BYTES);
            prop_assert!(std::str::from_utf8(output.as_bytes()).is_ok());
            prop_assert!(output.ends_with(MORE));
            let prefix = output.strip_suffix(MORE).unwrap();
            prop_assert!(source.starts_with(prefix));
            prop_assert_eq!(source.len(), original.len());
            prop_assert_eq!(source, original);
            let state = State::default();
            let before = state.clone();
            prop_assert!(format_page(&state, None).is_ok());
            prop_assert_eq!(state, before);
        }
    }
}
