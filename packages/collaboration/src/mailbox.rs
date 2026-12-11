//! Agent 邮件的纯选择与模型数据投影。
use magumu_session_api::{Id, Mail, MailDelivery};

/// 选择本轮可接收的邮件；已排队邮件仅交给其绑定的执行项。
pub fn pending_mail(mail: &[Mail], agent: Id, execution: Id) -> Vec<Id> {
    mail.iter()
        .filter(|message| message.to == agent)
        .filter(|message| match message.delivery {
            MailDelivery::Pending => true,
            MailDelivery::Queued { execution: owner } => owner == execution,
            _ => false,
        })
        .map(|message| message.id)
        .collect()
}

/// 保留 Agent 来源、回复和任务关联；正文以 JSON 字符串编码为数据。
pub fn mail_context(mail: &[Mail], agent: Id, run: Option<(Id, Id)>) -> String {
    let historical = mail
        .iter()
        .filter(|message| {
            message.to == agent && message.delivery == MailDelivery::Historical
        })
        .rev()
        .take(20)
        .map(|message| message.id)
        .collect::<Vec<_>>();
    mail.iter()
        .filter(|message| message.to == agent)
        .filter(|message| match message.delivery {
            MailDelivery::RecipientDestroyed => false,
            MailDelivery::Historical => historical.contains(&message.id),
            MailDelivery::Pending => true,
            MailDelivery::Queued { execution } => {
                run.is_none_or(|(_, current)| execution == current)
            }
            MailDelivery::Delivered { run: owner, .. } => {
                run.is_some_and(|(current, _)| owner == current)
            }
        })
        .map(|message| {
            serde_json::json!({
                "kind": "agent_mail",
                "id": message.id,
                "from_agent": message.from,
                "to_agent": message.to,
                "task": message.task,
                "reply_to": message.reply_to,
                "text": message.text,
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
