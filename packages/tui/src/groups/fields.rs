//! 群表单的字段与动作构造，选择值保留创建时的身份。
use super::*;
use magumu_session_api::{Command, TaskBudget, collaboration::*};
#[derive(Clone)]
pub(super) struct Field {
    pub label: String,
    pub editor: crate::editor::Editor,
    pub choices: Vec<(Id, String)>,
    pub selected: Vec<Id>,
    pub cursor: usize,
    pub multiple: bool,
}
impl Field {
    pub fn text(label: &str, text: &str) -> Self {
        let mut editor = crate::editor::Editor::default();
        editor.insert(text);
        Self {
            label: label.into(),
            editor,
            choices: vec![],
            selected: vec![],
            cursor: 0,
            multiple: false,
        }
    }
    pub fn choose(
        label: &str,
        choices: Vec<(Id, String)>,
        multiple: bool,
    ) -> Self {
        Self {
            choices,
            multiple,
            ..Self::text(label, "")
        }
    }
    pub fn value(&self) -> &str {
        self.editor.text.trim()
    }
    pub fn id(&self) -> Result<Id> {
        self.selected.first().copied().ok_or_else(|| {
            Error::InvalidArguments(format!("请选择{}", self.label))
        })
    }
    pub fn number<T: std::str::FromStr>(&self) -> Result<T> {
        self.value().parse().map_err(|_| {
            Error::InvalidArguments(format!("{}须为有效数字", self.label))
        })
    }
    fn optional_number(&self) -> Result<Option<u64>> {
        if self.value().is_empty() {
            return Ok(None);
        }
        let number = self.number()?;
        if number == 0 {
            return Err(failure(format!("{}须为正数", self.label)));
        }
        Ok(Some(number))
    }
    fn boolean(&self) -> Result<bool> {
        if self.value().is_empty() {
            return Ok(false);
        }
        self.value()
            .parse()
            .map_err(|_| failure(format!("{}须为true或false", self.label)))
    }
}
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Create,
    Rename(Id),
    Members(Id),
    Roles(Id),
    Task(Id, Id),
    Mention(Id, WindowId, BufferId, u64),
    Route(Id, Id),
    Retry(Id, Id),
    Control(Id),
    MemberGroup(Id),
}
#[derive(Clone)]
pub(crate) struct Form {
    pub(super) kind: Kind,
    pub(super) revision: u64,
    pub(super) routing_revision: u64,
    pub(super) fields: Vec<Field>,
    pub(super) mentions: Vec<(Mention, String)>,
    pub(super) active: usize,
    pub(super) window: WindowId,
    pub(super) return_focus: Option<(TabId, WindowId)>,
}
impl Form {
    pub(super) fn lines(&self, ui: &Ui) -> Vec<String> {
        let field = &self.fields[self.active];
        let mut lines = vec![
            format!(
                "▶ {} · {}/{} · r{}",
                field.label,
                self.active + 1,
                self.fields.len(),
                self.revision
            ),
            "Tab切项 Enter提交 Esc返回".into(),
        ];
        let visible = ui.group_form_rows(self.window).saturating_sub(3).max(1);
        if field.choices.is_empty() {
            lines.extend(
                self.fields
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != self.active)
                    .take(visible)
                    .map(|(_, field)| {
                        format!("  {}：{}", field.label, field.value())
                    }),
            );
        } else {
            let start = field.cursor.saturating_sub(visible - 1);
            for (cursor, (id, label)) in
                field.choices.iter().enumerate().skip(start).take(visible)
            {
                lines.push(format!(
                    "  {} [{}] {} #{}",
                    if cursor == field.cursor { "›" } else { " " },
                    if field.selected.contains(id) {
                        "✓"
                    } else {
                        " "
                    },
                    label,
                    id
                ));
            }
            lines.push(format!(
                "↑↓ Space选择 · {}/{} · 已选{}",
                field.cursor + 1,
                field.choices.len(),
                field.selected.len()
            ));
        }
        if !ui.message.is_empty() {
            lines.push(format!("状态：{}", ui.message));
        }
        lines.push("Ctrl+r刷新修订 · 文字直接编辑".into());
        lines
    }
    pub(super) fn command(&self, ui: &Ui) -> Result<Command> {
        let f = &self.fields;
        let action = match self.kind {
            Kind::Create => Action::Create {
                name: f[0].value().into(),
                coordinator: f[1].id()?,
                members: f[2].selected.clone(),
                budget: Budget {
                    max_hops: f[3].number()?,
                    max_deliveries: f[4].number()?,
                },
            },
            Kind::Rename(group) => Action::Rename {
                group,
                revision: self.revision,
                name: f[0].value().into(),
            },
            Kind::Members(group) if f[1].value() == "remove" => {
                Action::RemoveMember {
                    group,
                    revision: self.revision,
                    agent: f[0].id()?,
                }
            }
            Kind::Members(group) => {
                if f[1].value() != "add" {
                    return Err(failure("成员操作须为add/remove"));
                }
                Action::UpsertMember {
                    group,
                    revision: self.revision,
                    member: Member {
                        agent: f[0].id()?,
                        manager: f[2].boolean()?,
                        explicit: true,
                        automatic: f[3].boolean()?,
                        interests: words(f[4].value()),
                    },
                }
            }
            Kind::Roles(group) => Action::SetAutomaticRoles {
                group,
                revision: self.revision,
                rules: f[0]
                    .selected
                    .iter()
                    .filter_map(|id| {
                        f[0].choices.iter().find(|(key, _)| key == id)
                    })
                    .map(|(_, role)| AutomaticRule {
                        role: role.clone(),
                        interests: words(f[1].value()),
                    })
                    .collect(),
            },
            Kind::MemberGroup(group) => Action::SetMemberGroup {
                group,
                revision: self.revision,
                name: f[0].value().into(),
                agents: f[1].selected.clone(),
            },
            Kind::Task(group, source) => self.task_action(group, source)?,
            Kind::Route(group, message) => Action::Route {
                group,
                message,
                revision: self.revision,
                routing_revision: self.routing_revision,
                mentions: f[0]
                    .selected
                    .iter()
                    .map(|id| self.mention(*id))
                    .collect::<Result<Vec<_>>>()?,
            },
            Kind::Retry(group, message) => Action::Retry {
                group,
                message,
                agent: f[0].id()?,
            },
            Kind::Control(group) => {
                let task = f[0].id()?;
                let revision = ui
                    .snapshot
                    .tasks
                    .get(&task)
                    .ok_or_else(|| failure("关联任务已移除"))?
                    .revision;
                let operation = match f[1].value() {
                    "assign" => TaskOperation::Assign { agent: f[2].id()? },
                    "start" => TaskOperation::Start,
                    "pause" => TaskOperation::Pause,
                    "resume" => TaskOperation::Resume,
                    "cancel" => TaskOperation::Cancel,
                    "accept" => TaskOperation::Accept,
                    _ => {
                        return Err(failure(
                            "任务操作须为assign/start/pause/resume/cancel/accept",
                        ));
                    }
                };
                Action::ControlTask {
                    group,
                    task,
                    revision,
                    operation,
                }
            }
            Kind::Mention(..) => return Err(failure("提及选择仅更新草稿")),
        };
        Ok(Command::Collaborate(action))
    }
    pub(super) fn mention(&self, id: Id) -> Result<Mention> {
        self.mentions
            .get(id as usize)
            .map(|(m, _)| m.clone())
            .ok_or_else(|| failure("提及选择已失效"))
    }
    fn task_action(&self, group: Id, source: Id) -> Result<Action> {
        let f = &self.fields;
        let assignee = f[2].selected.first().copied();
        let start = f[9].boolean()?;
        if start && assignee.is_none() {
            return Err(failure("开始任务前请选择执行者，草稿保留"));
        }
        Ok(Action::CreateTask {
            group,
            source,
            title: f[0].value().into(),
            acceptance: f[1].value().into(),
            budget: TaskBudget {
                max_model_requests: f[4].optional_number()?,
                max_input_tokens: f[5].optional_number()?,
                max_output_tokens: f[6].optional_number()?,
                max_tool_calls: f[7].optional_number()?,
            },
            dependencies: f[8].selected.clone(),
            assignee,
            reviewer: f[3].selected.first().copied(),
            start,
        })
    }
}
fn words(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
