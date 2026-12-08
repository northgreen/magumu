//! 推理命令只构造类型化业务命令；实际能力与持久确认由 agent 所有者处理。
use crate::Ui;
use magumu_session_api::{Command, Error, Result, thinking};

impl Ui {
    pub(crate) fn thinking_command(
        &mut self,
        arguments: Vec<&str>,
    ) -> Result<Option<Command>> {
        let (default, value) = match arguments.as_slice() {
            [] => (false, None),
            ["default"] => (true, None),
            ["default", value] => (true, Some(*value)),
            [value] => (false, Some(*value)),
            _ => {
                return Err(Error::InvalidArguments(
                    "用法：/thinking [default] [等级|inherit]".into(),
                ));
            }
        };
        let agent = if default {
            None
        } else {
            Some(
                self.agent()
                    .ok_or_else(|| {
                        Error::Unknown(
                            "未找到当前 agent，请先通过 /agent <名称> <角色> 创建或选择"
                                .into(),
                        )
                    })?
                    .id,
            )
        };
        let Some(value) = value else {
            let selected = agent.map_or_else(
                || self.snapshot.thinking.clone(),
                |id| thinking::effective(&self.snapshot, id),
            );
            self.notify(
                crate::notifications::Level::Info,
                format!(
                    "推理等级：{}",
                    selected.as_ref().map(thinking::name).unwrap_or("模型默认")
                ),
            );
            return Ok(None);
        };
        let thinking = if value == "inherit" {
            None
        } else {
            Some(thinking::parse(value)?)
        };
        Ok(Some(Command::SetThinking { agent, thinking }))
    }
}
