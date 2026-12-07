//! 群动作专属的字段装配，字段顺序与显示使用同一声明。
use super::*;
use magumu_session_api::collaboration::{DeliveryState, Mention};
impl Ui {
    fn agent_choices(&self) -> Vec<(Id, String)> {
        self.snapshot
            .agents
            .values()
            .map(|a| (a.id, a.name.clone()))
            .collect()
    }
    fn member_choices(&self, group: Id) -> Result<Vec<(Id, String)>> {
        Ok(self
            .group(group)?
            .members
            .iter()
            .filter(|m| m.effective())
            .filter_map(|m| self.snapshot.agents.get(&m.agent))
            .filter(|a| a.enabled)
            .map(|a| (a.id, a.name.clone()))
            .collect())
    }
    fn mention_choices(&self, group: Id) -> Result<Vec<(Mention, String)>> {
        let mut choices: Vec<_> = self
            .member_choices(group)?
            .into_iter()
            .map(|(agent, name)| (Mention::Agent { agent }, name))
            .collect();
        choices.extend(self.group(group)?.member_groups.iter().map(|g| {
            (
                Mention::MemberGroup {
                    name: g.name.clone(),
                },
                format!("成员集合 {}", g.name),
            )
        }));
        Ok(choices)
    }
    pub(crate) fn group_create(&mut self) -> Result<()> {
        let choices = self.agent_choices();
        self.open_group_form(
            Kind::Create,
            0,
            vec![
                Field::text("名称", ""),
                Field::choose("协调者", choices.clone(), false),
                Field::choose("成员（多选）", choices, true),
                Field::text("传播跳数", "8"),
                Field::text("投递预算", "64"),
            ],
            vec![],
        )
    }
    pub(super) fn group_form(&mut self, action: &str) -> Result<()> {
        let id = self.group_context()?;
        let group = self.group(id)?.clone();
        let choices = self.agent_choices();
        let mut mentions = vec![];
        let (kind, fields) = match action {
            "group.rename" => {
                (Kind::Rename(id), vec![Field::text("名称", &group.name)])
            }
            "group.members" => (
                Kind::Members(id),
                vec![
                    Field::choose("成员", choices, false),
                    Field::text("操作 add/remove", "add"),
                    Field::text("管理员 true/false", "false"),
                    Field::text("自动参与 true/false", "false"),
                    Field::text("兴趣词（逗号分隔）", ""),
                ],
            ),
            "group.member_group" => (
                Kind::MemberGroup(id),
                vec![
                    Field::text("成员集合名称", ""),
                    Field::choose(
                        "集合成员（多选）",
                        self.member_choices(id)?,
                        true,
                    ),
                ],
            ),
            "group.roles" => {
                let mut roles = Field::choose(
                    "自动角色（多选）",
                    self.snapshot
                        .roles
                        .keys()
                        .enumerate()
                        .map(|(i, role)| (i as Id, role.clone()))
                        .collect(),
                    true,
                );
                roles.selected = roles
                    .choices
                    .iter()
                    .filter(|(_, role)| {
                        group
                            .automatic_rules
                            .iter()
                            .any(|rule| rule.role == *role)
                    })
                    .map(|(id, _)| *id)
                    .collect();
                (
                    Kind::Roles(id),
                    vec![roles, Field::text("兴趣词（逗号分隔）", "")],
                )
            }
            "group.task" => {
                let source = self.group_selected(id)?;
                let text = self
                    .snapshot
                    .collaboration
                    .messages
                    .iter()
                    .find(|m| m.id == source)
                    .map(|m| m.text.as_str())
                    .unwrap_or("");
                (
                    Kind::Task(id, source),
                    vec![
                        Field::text("任务正文", text),
                        Field::text("验收条件", ""),
                        Field::choose(
                            "执行者（可留空）",
                            choices.clone(),
                            false,
                        ),
                        Field::choose("审查者（可留空）", choices, false),
                        Field::text("模型请求预算（可留空）", ""),
                        Field::text("输入token预算（可留空）", ""),
                        Field::text("输出token预算（可留空）", ""),
                        Field::text("工具调用预算（可留空）", ""),
                        Field::choose(
                            "依赖任务（多选）",
                            self.snapshot
                                .tasks
                                .values()
                                .map(|t| (t.id, t.title.clone()))
                                .collect(),
                            true,
                        ),
                        Field::text("立即开始 true/false（留空false）", ""),
                    ],
                )
            }
            "group.mention" | "group.route" => {
                mentions = self.mention_choices(id)?;
                let field = Field::choose(
                    "成员或成员集合",
                    mentions
                        .iter()
                        .enumerate()
                        .map(|(i, (_, label))| (i as Id, label.clone()))
                        .collect(),
                    action == "group.route",
                );
                if action == "group.route" {
                    (Kind::Route(id, self.group_selected(id)?), vec![field])
                } else {
                    self.group_focus_input(id)?;
                    let window = self.desktop.focused().unwrap();
                    let buffer = self.desktop.window(window).unwrap().buffer;
                    let revision =
                        self.desktop.buffer(buffer).unwrap().revision;
                    (Kind::Mention(id, window, buffer, revision), vec![field])
                }
            }
            "group.retry" => {
                let source = self.group_selected(id)?;
                let message = self
                    .snapshot
                    .collaboration
                    .messages
                    .iter()
                    .find(|m| m.id == source)
                    .ok_or_else(|| failure("消息已移除"))?;
                let choices = message
                    .deliveries
                    .iter()
                    .filter(|d| {
                        matches!(d.state, DeliveryState::Blocked { .. })
                    })
                    .map(|d| (d.agent, format!("Agent #{}", d.agent)))
                    .collect();
                (
                    Kind::Retry(id, source),
                    vec![Field::choose("受阻接收者", choices, false)],
                )
            }
            "group.tasks" => {
                let tasks = self
                    .snapshot
                    .collaboration
                    .tasks
                    .iter()
                    .filter(|l| l.group == id)
                    .filter_map(|l| self.snapshot.tasks.get(&l.task))
                    .map(|t| (t.id, t.title.clone()))
                    .collect();
                (
                    Kind::Control(id),
                    vec![
                        Field::choose("关联任务", tasks, false),
                        Field::text(
                            "任务操作 assign/start/pause/resume/cancel/accept",
                            "pause",
                        ),
                        Field::choose(
                            "分配成员（assign时填写）",
                            self.member_choices(id)?,
                            false,
                        ),
                    ],
                )
            }
            _ => return Err(failure("未知群表单")),
        };
        self.open_group_form(kind, group.revision, fields, mentions)
    }
    fn open_group_form(
        &mut self,
        kind: Kind,
        revision: u64,
        fields: Vec<Field>,
        mentions: Vec<(Mention, String)>,
    ) -> Result<()> {
        let return_focus =
            self.desktop.active_tab().zip(self.desktop.focused());
        let routing_revision = match kind {
            Kind::Route(group, message) => {
                self.group_routing_revision(group, message)
            }
            _ => 0,
        };
        let tab = self.desktop.create_tab("群表单");
        self.desktop.select_tab(tab).map_err(failure)?;
        let summary = self
            .desktop
            .create_buffer("群表单说明", AppBuffer::extension());
        let window = self
            .desktop
            .add_tiled(tab, summary, true)
            .map_err(failure)?;
        let mut content = AppBuffer::extension();
        content.pane = Some(Default::default());
        content.pane.as_mut().unwrap().editor = fields[0].editor.clone();
        let buffer = self.desktop.create_buffer("当前字段", content);
        let input = self
            .desktop
            .split(window, Axis::Vertical, SplitSize::Second(6))
            .map_err(failure)?;
        self.bind_window(input, buffer)?;
        self.groups.pages.insert(summary, Page::Summary(buffer));
        self.groups.pages.insert(
            buffer,
            Page::Form(Form {
                kind,
                revision,
                fields,
                mentions,
                routing_revision,
                active: 0,
                window: input,
                return_focus,
            }),
        );
        self.focus_window(input)?;
        self.refresh_groups();
        Ok(())
    }
    pub(super) fn group_routing_revision(&self, group: Id, message: Id) -> u64 {
        self.snapshot
            .collaboration
            .routes
            .iter()
            .filter(|r| r.group == group && r.message == message)
            .map(|r| r.routing_revision.saturating_add(1))
            .max()
            .unwrap_or(0)
    }
}
