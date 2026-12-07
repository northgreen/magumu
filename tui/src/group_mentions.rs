//! 群草稿的结构化提及；身份只来自明确选择，正文始终保留。
use std::{fmt, ops::Range};

use magumu_session_api::{
    Id, Snapshot,
    collaboration::{Group, Mention},
};
use unicode_segmentation::UnicodeSegmentation;

/// 一次明确选择及其正文位置，范围使用 UTF-8 字节。
#[derive(Clone, Debug, PartialEq)]
pub struct MentionToken {
    pub range: Range<usize>,
    pub mention: Mention,
    pub label: String,
}

/// 随 Buffer 保存的群草稿身份；切换窗口无需改变此值。
#[derive(Clone, Debug, PartialEq)]
pub struct MentionDraft {
    pub group: Id,
    pub tokens: Vec<MentionToken>,
}

/// 明确的提及处理失败；调用方保留草稿并展示错误。
#[derive(Clone, Debug, PartialEq)]
pub enum MentionError {
    InvalidRange(Range<usize>),
    InvalidTokens,
    EditMismatch,
    InvalidLabel,
    WrongGroup { expected: Id, actual: Id },
    InvalidMention(Mention),
}

impl fmt::Display for MentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRange(range) => {
                write!(f, "提及编辑范围无效：{range:?}")
            }
            Self::InvalidTokens => f.write_str("提及位置与草稿正文失去同步"),
            Self::EditMismatch => f.write_str("实际编辑与提供的替换范围不一致"),
            Self::InvalidLabel => {
                f.write_str("提及标签须包含可显示名称且保持单行")
            }
            Self::WrongGroup { expected, actual } => {
                write!(f, "草稿属于群 {expected}，当前群为 {actual}")
            }
            Self::InvalidMention(mention) => {
                write!(f, "提及身份已失效：{mention:?}")
            }
        }
    }
}
impl std::error::Error for MentionError {}

fn validate_range(
    text: &str,
    range: &Range<usize>,
) -> Result<(), MentionError> {
    let is_boundary = |offset| {
        offset == text.len()
            || text
                .grapheme_indices(true)
                .any(|(index, _)| index == offset)
    };
    if range.start > range.end
        || range.end > text.len()
        || !is_boundary(range.start)
        || !is_boundary(range.end)
    {
        return Err(MentionError::InvalidRange(range.clone()));
    }
    Ok(())
}

/// 提取经正文核对的提及范围，附件路径扫描须排除这些范围。
pub fn attachment_ranges(
    text: &str,
    draft: &MentionDraft,
) -> Result<Vec<Range<usize>>, MentionError> {
    let mut end = 0;
    let mut ranges = Vec::with_capacity(draft.tokens.len());
    for token in &draft.tokens {
        validate_range(text, &token.range)?;
        if token.range.start < end
            || token.label.is_empty()
            || text.get(token.range.clone())
                != Some(format!("@{}", token.label).as_str())
        {
            return Err(MentionError::InvalidTokens);
        }
        end = token.range.end;
        ranges.push(token.range.clone());
    }
    Ok(ranges)
}

/// 按已发生的真实字节替换调整身份，相交提及作废。
/// 须在每次编辑后调用；错误时 tokens 保持原值。
pub fn update_tokens(
    before: &str,
    after: &str,
    draft: &mut MentionDraft,
    replaced: Range<usize>,
    replacement: &str,
) -> Result<(), MentionError> {
    validate_range(before, &replaced)?;
    attachment_ranges(before, draft)?;
    let mut expected = before.to_owned();
    expected.replace_range(replaced.clone(), replacement);
    if expected != after {
        return Err(MentionError::EditMismatch);
    }
    let mut next = draft.clone();
    next.tokens.retain_mut(|token| {
        if token.range.end <= replaced.start {
            return true;
        }
        if token.range.start < replaced.end {
            return false;
        }
        let start = token.range.start - replaced.len() + replacement.len();
        let end = token.range.end - replaced.len() + replacement.len();
        token.range = start..end;
        true
    });
    // 拼接可能合并组合字符；合并后的提及失去独立字素位置。
    next.tokens
        .retain(|token| validate_range(after, &token.range).is_ok());
    attachment_ranges(after, &next)?;
    draft.tokens = next.tokens;
    Ok(())
}

/// 替换普通正文并同步提及；普通 @ 文本保持普通文本。
pub fn replace(
    text: &mut String,
    draft: &mut MentionDraft,
    range: Range<usize>,
    replacement: &str,
) -> Result<(), MentionError> {
    validate_range(text, &range)?;
    let mut after = text.clone();
    after.replace_range(range.clone(), replacement);
    update_tokens(text, &after, draft, range, replacement)?;
    *text = after;
    Ok(())
}

/// 插入明确选择；标签只用于显示，返回完整 @ 标签的范围。
pub fn insert(
    text: &mut String,
    draft: &mut MentionDraft,
    range: Range<usize>,
    mention: Mention,
    label: &str,
) -> Result<Range<usize>, MentionError> {
    if label.trim().is_empty() || label.chars().any(char::is_control) {
        return Err(MentionError::InvalidLabel);
    }
    validate_range(text, &range)?;
    let replacement = format!("@{label}");
    let inserted = range.start..range.start + replacement.len();
    let mut after = text.clone();
    after.replace_range(range.clone(), &replacement);
    validate_range(&after, &inserted)?;
    update_tokens(text, &after, draft, range, &replacement)?;
    draft.tokens.push(MentionToken {
        range: inserted.clone(),
        mention,
        label: label.to_owned(),
    });
    draft.tokens.sort_by_key(|token| token.range.start);
    *text = after;
    Ok(inserted)
}

fn active_member(group: &Group, snapshot: &Snapshot, id: Id) -> bool {
    group
        .members
        .iter()
        .any(|member| member.agent == id && member.effective())
        && snapshot.agents.get(&id).is_some_and(|agent| agent.enabled)
}

fn valid_mention(
    group: &Group,
    snapshot: &Snapshot,
    mention: &Mention,
) -> bool {
    match mention {
        Mention::Agent { agent } => active_member(group, snapshot, *agent),
        Mention::MemberGroup { name } => {
            let mut matches =
                group.member_groups.iter().filter(|item| item.name == *name);
            let Some(item) = matches.next() else {
                return false;
            };
            matches.next().is_none()
                && !item.agents.is_empty()
                && item
                    .agents
                    .iter()
                    .all(|id| active_member(group, snapshot, *id))
        }
    }
}

/// 发送前重新校验群与有效身份，按首次出现顺序去重。
/// 失败只返回错误，正文及 token 均保留。
pub fn collect_mentions(
    text: &str,
    draft: &MentionDraft,
    group: &Group,
    snapshot: &Snapshot,
) -> Result<Vec<Mention>, MentionError> {
    if draft.group != group.id {
        return Err(MentionError::WrongGroup {
            expected: draft.group,
            actual: group.id,
        });
    }
    attachment_ranges(text, draft)?;
    let mut mentions = Vec::new();
    for token in &draft.tokens {
        if !valid_mention(group, snapshot, &token.mention) {
            return Err(MentionError::InvalidMention(token.mention.clone()));
        }
        if !mentions.contains(&token.mention) {
            mentions.push(token.mention.clone());
        }
    }
    Ok(mentions)
}

/// 候选显示文本与插入标签分离，显示文本携带身份消除重名。
#[derive(Clone, Debug, PartialEq)]
pub struct MentionCandidate {
    pub mention: Mention,
    pub label: String,
    pub display: String,
}

/// 与已有命令候选保持相同的 100 项上限，零预算返回空列表。
pub fn candidates(
    group: &Group,
    snapshot: &Snapshot,
    query: &str,
    limit: usize,
) -> Vec<MentionCandidate> {
    let query = query.trim_start_matches('@').to_lowercase();
    let agents = group.members.iter().filter_map(|member| {
        if !member.effective() {
            return None;
        }
        let agent = snapshot.agents.get(&member.agent)?;
        (agent.enabled && agent.name.to_lowercase().contains(&query)).then(
            || MentionCandidate {
                mention: Mention::Agent { agent: agent.id },
                label: agent.name.clone(),
                display: format!("{} [agent:{}]", agent.name, agent.id),
            },
        )
    });
    let groups = group.member_groups.iter().filter_map(|item| {
        let mention = Mention::MemberGroup {
            name: item.name.clone(),
        };
        (item.name.to_lowercase().contains(&query)
            && valid_mention(group, snapshot, &mention))
        .then(|| MentionCandidate {
            mention,
            label: item.name.clone(),
            display: format!(
                "{} [group:{} / set:{}]",
                item.name, group.id, item.name
            ),
        })
    });
    agents.chain(groups).take(limit.min(100)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    fn fixture() -> (Group, Snapshot, MentionDraft) {
        let group: Group = serde_json::from_value(json!({
            "id": 1, "name": "群", "revision": 0, "coordinator": 2,
            "members": [
                {"agent": 2, "manager": false, "explicit": true, "automatic": false},
                {"agent": 3, "manager": false, "explicit": true, "automatic": false}
            ],
            "member_groups": [{"name": "团队", "agents": [2, 3]}],
            "paused": false, "budget": {"max_hops": 8, "max_deliveries": 64}
        })).unwrap();
        let mut snapshot = Snapshot::default();
        for id in [2, 3] {
            snapshot.agents.insert(
                id,
                serde_json::from_value(json!({
                    "id": id, "name": "同名", "role": "r", "model": "m",
                    "workspace": "/tmp", "session": 1, "current": null,
                    "queue": [], "revision": 0, "enabled": true
                }))
                .unwrap(),
            );
        }
        (
            group,
            snapshot,
            MentionDraft {
                group: 1,
                tokens: vec![],
            },
        )
    }

    fn agent(id: Id) -> Mention {
        Mention::Agent { agent: id }
    }

    proptest! {
        #[test]
        fn identity_and_group_ownership_are_stable(
            id in 2u64..=3, other_group in 2u64..u64::MAX,
        ) {
            let (mut group, mut snapshot, mut draft) = fixture();
            let mut text = String::from("@普通 ");
            let end = text.len();
            insert(&mut text, &mut draft, end..end, agent(id), "同名").unwrap();
            prop_assert_eq!(collect_mentions(&text, &draft, &group, &snapshot).unwrap(), vec![agent(id)]);
            let saved = draft.clone();
            group.id = other_group;
            prop_assert!(collect_mentions(&text, &draft, &group, &snapshot).is_err());
            group.id = 1;
            snapshot.agents.get_mut(&id).unwrap().enabled = false;
            prop_assert!(collect_mentions(&text, &draft, &group, &snapshot).is_err());
            snapshot.agents.get_mut(&id).unwrap().enabled = true;
            group.members.iter_mut().filter(|member| member.agent == id)
                .for_each(|member| member.explicit = false);
            prop_assert!(collect_mentions(&text, &draft, &group, &snapshot).is_err());
            prop_assert_eq!(draft, saved);
        }

        #[test]
        fn edits_preserve_only_selected_identity(
            prefix in "[a-z]{0,20}", suffix in "[a-z]{0,20}",
            label in prop::sample::select(vec!["成员", "é", "e\u{301}", "👩‍💻"]),
        ) {
            let (group, snapshot, mut draft) = fixture();
            let mut text = format!("{prefix} {suffix} @普通");
            let offset = prefix.len() + 1;
            let range = insert(&mut text, &mut draft, offset..offset, agent(2), label).unwrap();
            prop_assert_eq!(collect_mentions(&text, &draft, &group, &snapshot).unwrap(), vec![agent(2)]);
            let old = text.clone();
            replace(&mut text, &mut draft, 0..0, "中 ").unwrap();
            prop_assert_eq!(&text, &format!("中 {old}"));
            prop_assert_eq!(draft.tokens[0].range.clone(), range.start + 4..range.end + 4);
            let range = draft.tokens[0].range.clone();
            replace(&mut text, &mut draft, range, "@普通").unwrap();
            prop_assert!(draft.tokens.is_empty());
            prop_assert!(text.ends_with("@普通"));
        }

        #[test]
        fn deletion_and_duplicate_mentions(count in 1usize..20) {
            let (group, snapshot, mut draft) = fixture();
            let mut text = String::new();
            for _ in 0..count {
                let end = text.len();
                insert(&mut text, &mut draft, end..end, agent(2), "同名").unwrap();
                let end = text.len();
                replace(&mut text, &mut draft, end..end, " ").unwrap();
            }
            prop_assert_eq!(collect_mentions(&text, &draft, &group, &snapshot).unwrap(), vec![agent(2)]);
            let end = text.len();
            replace(&mut text, &mut draft, 0..end, "").unwrap();
            prop_assert!(draft.tokens.is_empty());
        }
    }

    #[test]
    fn names_are_labels_and_plain_mentions_stay_plain() {
        let (group, snapshot, mut draft) = fixture();
        let choices = candidates(&group, &snapshot, "同", 1000);
        assert_eq!(choices.len(), 2);
        assert_ne!(choices[0].display, choices[1].display);
        assert_ne!(choices[0].mention, choices[1].mention);
        let mut text = "@同名 ".to_owned();
        insert(&mut text, &mut draft, 8..8, agent(3), "同名").unwrap();
        assert_eq!(attachment_ranges(&text, &draft).unwrap(), vec![8..15]);
        assert_eq!(
            collect_mentions(&text, &draft, &group, &snapshot).unwrap(),
            vec![agent(3)]
        );
        assert!(candidates(&group, &snapshot, "", 0).is_empty());
    }

    #[test]
    fn group_and_membership_changes_preserve_failed_draft() {
        let (mut group, mut snapshot, mut draft) = fixture();
        let mut text = String::new();
        let mention = Mention::MemberGroup {
            name: "团队".into(),
        };
        insert(&mut text, &mut draft, 0..0, mention.clone(), "团队").unwrap();
        assert_eq!(
            collect_mentions(&text, &draft, &group, &snapshot).unwrap(),
            vec![mention]
        );
        let saved = draft.clone();
        group.id = 9;
        assert!(matches!(
            collect_mentions(&text, &draft, &group, &snapshot),
            Err(MentionError::WrongGroup { .. })
        ));
        group.id = 1;
        snapshot.agents.get_mut(&3).unwrap().enabled = false;
        assert!(matches!(
            collect_mentions(&text, &draft, &group, &snapshot),
            Err(MentionError::InvalidMention(_))
        ));
        snapshot.agents.get_mut(&3).unwrap().enabled = true;
        group.members.retain(|member| member.agent != 3);
        assert!(collect_mentions(&text, &draft, &group, &snapshot).is_err());
        group.member_groups.clear();
        assert!(collect_mentions(&text, &draft, &group, &snapshot).is_err());
        assert_eq!(draft, saved);
    }

    #[test]
    fn invalid_utf8_graphemes_and_edit_reports_fail_atomically() {
        let (_, _, mut draft) = fixture();
        let mut text = "e\u{301}中👩‍💻".to_owned();
        let original = text.clone();
        for range in [1..1, 2..2, 4..4, 10..10, 99..99] {
            assert!(replace(&mut text, &mut draft, range, "x").is_err());
            assert_eq!(text, original);
        }
        assert_eq!(
            update_tokens(&text, "wrong", &mut draft, 0..0, "x"),
            Err(MentionError::EditMismatch)
        );
        assert!(draft.tokens.is_empty());
    }

    #[test]
    fn insertion_inside_token_invalidates_without_guessing() {
        let (_, _, mut draft) = fixture();
        let mut text = String::new();
        insert(&mut text, &mut draft, 0..0, agent(2), "ab").unwrap();
        replace(&mut text, &mut draft, 2..2, "X").unwrap();
        assert_eq!(text, "@aXb");
        assert!(draft.tokens.is_empty());
        replace(&mut text, &mut draft, 2..3, "").unwrap();
        assert_eq!(text, "@ab");
        assert!(draft.tokens.is_empty());
    }
}
