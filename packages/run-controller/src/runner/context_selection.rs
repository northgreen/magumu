//! ctx选择器只解析稳定消息身份；ordinal只返回展示，不能作为tag输入。
#[cfg(test)]
#[path = "context_selection_properties.rs"]
mod property_tests;
use crate::*;
use magumu_knowledge::Error as KnowledgeError;
use serde_json::Value;

/// 已验证的单来源或连续原文范围，调用方仍须逐条实时授权。
pub(super) struct Selection {
    pub sources: Vec<SourceRef>,
}
impl Selection {
    pub fn parse(session: &Session, args: &Value) -> Result<Self> {
        let selectors = ["message", "tag", "start", "drop"];
        if selectors
            .iter()
            .filter(|key| args.get(**key).is_some())
            .count()
            != 1
        {
            return Err(Error::InvalidArguments(
                "需要且只能选择message、tag、start/end或drop之一".into(),
            ));
        }
        if args.get("end").is_some() && args.get("start").is_none() {
            return Err(Error::InvalidArguments("end需要start".into()));
        }
        let mut part = part(args)?;
        let ids = if let Some(tag) = args.get("tag") {
            let tag =
                tag.as_str().ok_or_else(|| invalid("tag须为稳定ID字符串"))?;
            let fields = tag.split(':').collect::<Vec<_>>();
            let id = positive(fields[0])?;
            part = match fields.as_slice() {
                [_] => part,
                [_, "content"] => SourcePart::Content,
                [_, "call", slot] => SourcePart::Call {
                    slot: slot.parse().map_err(|_| invalid("tag call slot"))?,
                },
                _ => {
                    return Err(invalid(
                        "tag格式为ID、ID:content或ID:call:slot",
                    ));
                }
            };
            vec![id]
        } else if let Some(drop) = args.get("drop") {
            parse_drop(drop)?
        } else {
            range_ids(session, args)?
        };
        let sources = ids
            .into_iter()
            .map(|id| {
                let mut source = session
                    .recovery
                    .sources
                    .iter()
                    .find(|entry| entry.reference.message == id)
                    .ok_or_else(|| Error::Unknown("context source".into()))?
                    .reference
                    .clone();
                source.part = part.clone();
                session
                    .recovery
                    .locate(&source, &session.messages)
                    .map_err(recovery_error)?;
                Ok(source)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { sources })
    }
}
fn range_ids(session: &Session, args: &Value) -> Result<Vec<u64>> {
    let start = args["start"]
        .as_u64()
        .or_else(|| args["message"].as_u64())
        .ok_or_else(|| invalid("需要稳定message ID"))?;
    let index = source_index(session, start)
        .ok_or_else(|| Error::Unknown("context start".into()))?;
    let count = if args.get("start").is_some() {
        if args.get("message_limit").is_some() {
            return Err(invalid("start/end不能与message_limit混用"));
        }
        let end = args["end"]
            .as_u64()
            .ok_or_else(|| invalid("start需要end"))?;
        let last = source_index(session, end)
            .filter(|last| *last >= index)
            .ok_or_else(|| invalid("end须为不早于start的稳定ID"))?;
        last - index + 1
    } else {
        page_number(args, "message_limit", 1)?
    };
    if count == 0 || count > 20 {
        return Err(invalid("恢复范围须为1..=20条消息"));
    }
    Ok(session.recovery.sources[index..]
        .iter()
        .take(count)
        .map(|entry| entry.reference.message)
        .collect())
}

// The source ledger is ordered by stable message ID, as in Recovery::locate.
fn source_index(session: &Session, message: u64) -> Option<usize> {
    session
        .recovery
        .sources
        .binary_search_by_key(&message, |entry| entry.reference.message)
        .ok()
}
fn part(args: &Value) -> Result<SourcePart> {
    let default = if args["verbose"].as_bool() == Some(false) {
        "content"
    } else {
        "message"
    };
    match args["part"].as_str().unwrap_or(default) {
        "message" => Ok(SourcePart::Message),
        "content" => Ok(SourcePart::Content),
        "call" => Ok(SourcePart::Call {
            slot: page_number(args, "slot", 0)?,
        }),
        _ => Err(invalid("part")),
    }
}
/// 批量drop的数字均为稳定message ID，不是屏幕序号；全体先解析再修改。
fn parse_drop(value: &Value) -> Result<Vec<u64>> {
    let text = value
        .as_str()
        .filter(|text| text.len() <= 4096)
        .ok_or_else(|| invalid("drop需要有界范围字符串"))?;
    let mut ids = std::collections::BTreeSet::new();
    for group in text.split(',') {
        let fields = group.trim().split('-').collect::<Vec<_>>();
        let (start, end) = match fields.as_slice() {
            [id] => {
                let id = positive(id.trim())?;
                (id, id)
            }
            [start, end] => (positive(start.trim())?, positive(end.trim())?),
            _ => return Err(invalid("drop格式如1-5,8,12-15")),
        };
        if end < start || end - start >= 50 {
            return Err(invalid("drop范围倒置或超过50条"));
        }
        ids.extend(start..=end);
        if ids.len() > 50 {
            return Err(invalid("drop最多50个稳定ID"));
        }
    }
    Ok(ids.into_iter().collect())
}
fn positive(text: &str) -> Result<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| invalid("稳定ID必须是正整数"))
}
fn invalid(text: &str) -> Error {
    Error::InvalidArguments(text.into())
}
pub(super) fn recovery_error(error: RecoveryError) -> Error {
    match error {
        RecoveryError::SourceDeleted => {
            Error::Knowledge(KnowledgeError::DeletedSource)
        }
        error => Error::Protocol(format!("{error:?}")),
    }
}
pub(super) fn page_number(
    args: &Value,
    key: &str,
    default: u64,
) -> Result<usize> {
    usize::try_from(args[key].as_u64().unwrap_or(default))
        .map_err(|_| invalid(&format!("{key}超出平台范围")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stable_tags_and_ranges_never_treat_ordinals_as_identities() {
        let mut session = Session {
            id: 7,
            messages: vec![
                Message::text("assistant", "甲乙原文"),
                Message::text("user", "同样正文"),
            ],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState {
                next_message: 900,
                ..Default::default()
            },
        };
        synchronize(&mut session).unwrap();
        let encoded = serde_json::to_value(&session.messages).unwrap();
        let selection =
            Selection::parse(&session, &json!({"tag":"901:content"})).unwrap();
        assert_eq!(selection.sources[0].message, 901);
        let page = session
            .recovery
            .expand(&session.messages, &selection.sources[0], 1, 2)
            .unwrap();
        assert_eq!(page.text, "乙原");
        let range = Selection::parse(
            &session,
            &json!({"start":901,"end":902,"verbose":true}),
        )
        .unwrap();
        assert_eq!(range.sources.len(), 2);
        assert_eq!(range.sources[0].part, SourcePart::Message);
        for args in [
            json!({"tag":"0"}),
            json!({"message":1}),
            json!({"tag":"901", "message":901}),
            json!({"start":902,"end":901}),
            json!({"end":902}),
        ] {
            assert!(Selection::parse(&session, &args).is_err());
        }
        assert_eq!(serde_json::to_value(&session.messages).unwrap(), encoded);
        session.recovery.deleted_sources.push(902);
        assert!(
            Selection::parse(&session, &json!({"drop":"901-902"})).is_err()
        );
        assert!(session.recovery.operations.is_empty());
    }
    #[test]
    fn drop_is_bounded_and_deduplicated() {
        assert_eq!(parse_drop(&json!("3-5,4,8")).unwrap(), vec![3, 4, 5, 8]);
        for text in
            ["", "0", "9-3", "1-51", "1--3", "1,", "18446744073709551616"]
        {
            assert!(parse_drop(&json!(text)).is_err(), "{text}");
        }
    }
}
