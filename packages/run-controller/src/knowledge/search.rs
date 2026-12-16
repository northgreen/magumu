//! 原文与事实采用同一实时来源权威，分页锚点不使用文本猜测。
use super::*;
use crate::{coordinator::Engine, runner::Authorization};
use serde_json::{Value, json};
impl Engine {
    /// Run 冻结的可见版本先去重；事实与原文分别以各自的实时主体读取
    /// 语义工作返回 Pending 后在 Actor 外等待，不把 SQLite 借用带出本次调用
    pub(crate) fn knowledge_search(
        &self,
        run: Id,
        agent: &Agent,
        task: &Execution,
        args: Value,
    ) -> Result<Authorization> {
        let runtime = self.knowledge.as_ref().unwrap();
        let principal = principal(agent, task);
        let query = args["query"].as_str().unwrap_or("");
        if query.trim().is_empty() {
            return Err(Error::InvalidArguments("空检索".into()));
        }
        let selected = selected_sources(&args);
        let scope =
            super::tools::note_scope(agent, self.session_of(agent.session)?);
        let dates = crate::context_query::DateRange::parse(&args)?;
        let mut selection = search_selection(&selected, scope);
        selection.from_ms = dates.from;
        selection.to_ms = dates.to;
        let visible_entries = self.knowledge_visible(run, agent, task);
        let limit = page_number(&args, "limit", 10)?;
        let offset = page_number(&args, "offset", 0)?;
        if !(1..=50).contains(&limit) {
            return Err(Error::InvalidArguments("limit须为1..=50".into()));
        }
        if offset > 10000 {
            return Err(Error::InvalidArguments("offset上限10000".into()));
        }
        let facts = runtime
            .store
            .search(
                &fact_principal(agent, task),
                knowledge::SearchQuery {
                    offset: offset as u32,
                    text: query.into(),
                    limit: limit as u32 + 1,
                    visible: visible_entries.clone(),
                    selection: selection.clone(),
                },
                None,
                None,
            )
            .map_err(bridge)?;
        let mut originals = Vec::new();
        let visible = self
            .snapshot
            .sessions
            .get(&agent.session)
            .map(|session| {
                let visible = session.recovery.visible_message_ids();
                session
                    .recovery
                    .sources
                    .iter()
                    .filter(|entry| visible.contains(&entry.reference.message))
                    .map(|entry| runtime.source(&entry.reference))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let messages = selected.is_empty()
            || selected.iter().any(|kind| kind == "message");
        let commits = selected.is_empty()
            || selected.iter().any(|kind| kind == "git_commit");
        let kind = match (messages, commits) {
            (true, false) => Some(knowledge::ArchiveKind::Message),
            (false, true) => Some(knowledge::ArchiveKind::GitCommit),
            _ => None,
        };
        let archives = if messages || commits {
            runtime
                .store
                .search_originals_filtered(
                    &principal,
                    query,
                    offset + limit + 1,
                    &visible,
                    kind,
                    |original| {
                        if let Some(session) = args["session"].as_u64() {
                            if original.source.session == "git_commit" {
                                return Ok(false);
                            }
                            let source = runtime
                                .agent_source(&original.source)
                                .map_err(|_| knowledge::Error::Conflict)?;
                            if source.session != session {
                                return Ok(false);
                            }
                        }
                        let time = if original.source.session == "git_commit" {
                            let commit: super::git::GitCommit =
                                serde_json::from_str(&original.payload)?;
                            commit.timestamp.checked_mul(1000)
                        } else {
                            let source = runtime
                                .agent_source(&original.source)
                                .map_err(|_| knowledge::Error::Conflict)?;
                            let message =
                                checked_message(&original.payload, &source)
                                    .map_err(|_| knowledge::Error::Conflict)?;
                            message.recorded_at_ms
                        };
                        Ok(dates.contains(time))
                    },
                )
                .map_err(bridge)?
        } else {
            vec![]
        };
        for original in archives {
            if original.source.session == "git_commit" {
                let commit: super::git::GitCommit =
                    serde_json::from_str(&original.payload)?;
                originals.push(super::ArchiveHit {
                    source: original.source,
                    agent_source: None,
                    kind: "git_commit".into(),
                    preview: commit.text.chars().take(256).collect::<String>(),
                });
                continue;
            }
            let source = runtime.agent_source(&original.source)?;
            let message = checked_message(&original.payload, &source)?;
            originals.push(super::ArchiveHit {
                source: original.source,
                agent_source: Some(source),
                kind: "message".into(),
                preview: message.content.chars().take(256).collect::<String>(),
            });
        }
        let more = originals.len() > offset.saturating_add(limit)
            || facts.len() > limit;
        let hits = originals
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>();
        let page = super::SearchPage {
            entries: facts
                .into_iter()
                .take(limit)
                .map(|hit| hit.entry)
                .collect::<Vec<_>>(),
            hits,
            next_offset: more.then_some((offset + limit) as u64),
        };
        if runtime.semantic.borrow().is_some()
            && (selected.is_empty()
                || selected.iter().any(|kind| {
                    ["memory", "note", "primer"].contains(&kind.as_str())
                }))
        {
            return Ok(runtime.start_semantic(
                fact_principal(agent, task),
                principal,
                knowledge::SearchQuery {
                    offset: offset as u32,
                    text: query.into(),
                    limit: limit as u32 + 1,
                    visible: visible_entries,
                    selection,
                },
                page,
                limit,
            ));
        }
        Ok(Authorization::Special(serde_json::to_value(page)?))
    }
    pub(crate) fn knowledge_expand_session(&self, args: &Value) -> Option<Id> {
        let reference = expand_reference(args).ok()?;
        let runtime = self.knowledge.as_ref()?;
        runtime
            .agent_source(&reference)
            .ok()
            .map(|source| source.session)
    }

    pub(crate) fn check_knowledge_expand(
        &self,
        agent: &Agent,
        task: &Execution,
        args: &Value,
    ) -> Result<()> {
        let runtime = self.knowledge.as_ref().unwrap();
        runtime.ingest(&self.snapshot)?;
        let reference = expand_reference(args)?;
        let count = message_page_limits(args)?.2;
        runtime
            .select_expand_sources(&principal(agent, task), &reference, count)
            .map(drop)
    }

    pub(crate) fn knowledge_expand(
        &mut self,
        agent: &Agent,
        task: &Execution,
        args: &Value,
        retained: Option<Result<Session>>,
    ) -> Result<Authorization> {
        let runtime = self.knowledge.as_ref().unwrap();
        runtime.ingest(&self.snapshot)?;
        let reference = expand_reference(args)?;
        let selected_part = args["part"].as_str().unwrap_or(
            if args["verbose"].as_bool() == Some(false) {
                "content"
            } else {
                "message"
            },
        );
        if reference.session == "git_commit" {
            let original = runtime
                .store
                .original(&principal(agent, task), &reference)
                .map_err(bridge)?;
            let offset = page_number(args, "offset", 0)?;
            let limit = page_number(args, "limit", 4096)?;
            if limit == 0 || limit > 8192 {
                return Err(Error::InvalidArguments("limit".into()));
            }
            if page_number(args, "message_limit", 1)? != 1 {
                return Err(Error::InvalidArguments(
                    "Git来源只支持单提交分页".into(),
                ));
            }
            let payload = match selected_part {
                "message" => original.payload,
                "content" => {
                    serde_json::from_str::<super::git::GitCommit>(
                        &original.payload,
                    )?
                    .text
                }
                _ => {
                    return Err(Error::InvalidArguments(
                        "Git来源不包含call部分".into(),
                    ));
                }
            };
            let total = payload.chars().count();
            if offset > total {
                return Err(Error::InvalidArguments("offset超出原文".into()));
            }
            let text: String =
                payload.chars().skip(offset).take(limit).collect();
            return Ok(Authorization::Special(json!({
                "source": reference,
                "text": text,
                "offset": offset,
                "next_offset": (offset + limit < total).then_some(offset + limit),
            })));
        }
        let (offset, limit, count) = message_page_limits(args)?;
        let principal = principal(agent, task);
        let candidates =
            runtime.select_expand_sources(&principal, &reference, count)?;
        let anchor = &candidates[0].0;
        let retained = retained.transpose()?;
        let session = self
            .snapshot
            .sessions
            .get(&anchor.session)
            .or(retained.as_ref())
            .filter(|session| {
                session.id == anchor.session
                    && session.recovery.project == anchor.project
            })
            .ok_or_else(|| Error::Unknown("context session".into()))?;
        if candidates.iter().any(|(source, _)| {
            session.recovery.deleted_sources.contains(&source.message)
        }) {
            return Err(Error::Knowledge(knowledge::Error::DeletedSource));
        }
        let mut remaining = limit;
        let mut pages = Vec::new();
        let mut restored = Vec::new();
        let mut next_source = None;
        let mut continuation = 0;
        let mut text = String::new();
        for (index, (source, reference)) in candidates.iter().enumerate() {
            if index > 0
                && source.message != candidates[index - 1].0.message + 1
            {
                return Err(Error::Knowledge(knowledge::Error::NotFound));
            }
            if remaining == 0 {
                next_source = Some(reference.clone());
                break;
            }
            let original = runtime
                .store
                .original(&principal, reference)
                .map_err(bridge)?;
            let message = checked_message(&original.payload, source)?;
            let part = match selected_part {
                "message" => original.payload,
                "content" => message.content,
                "call" => {
                    let slot = page_number(args, "slot", 0)?;
                    serde_json::to_string(message.calls.get(slot).ok_or_else(
                        || Error::InvalidArguments("call slot不存在".into()),
                    )?)?
                }
                _ => return Err(Error::InvalidArguments("part".into())),
            };
            let start = if index == 0 { offset } else { 0 };
            let total = part.chars().count();
            if start > total {
                return Err(Error::InvalidArguments("offset超出原文".into()));
            }
            let page: String =
                part.chars().skip(start).take(remaining).collect();
            let used = page.chars().count();
            let next = start + used;
            text.push_str(&page);
            remaining -= used;
            pages.push(json!({"source":reference,"text":page,"offset":start,"total_chars":total}));
            restored.push(source.clone());
            if next < total {
                next_source = Some(reference.clone());
                continuation = next;
                break;
            }
        }
        let mut recovery = session.recovery.clone();
        for source in &restored {
            recovery
                .restore(source, &session.messages)
                .map_err(|error| Error::Protocol(format!("{error:?}")))?;
        }
        self.commit_context_recovery(
            anchor.session,
            retained,
            recovery,
            restored.len() as u64,
        );
        let next_offset = next_source.as_ref().map(|_| continuation);
        Ok(Authorization::Special(
            json!({"source":reference,"text":text,"pages":pages,
            "offset":offset,"next_source":next_source,"next_offset":next_offset}),
        ))
    }
}

impl KnowledgeRuntime {
    fn select_expand_sources(
        &self,
        principal: &str,
        reference: &knowledge::SourceRef,
        count: usize,
    ) -> Result<Vec<(SourceRef, knowledge::SourceRef)>> {
        let anchor = self.agent_source(reference)?;
        let mut candidates: Vec<(SourceRef, knowledge::SourceRef)> =
            Vec::with_capacity(count);
        for original in self.authority.originals.borrow().values() {
            let Ok(source) = self.agent_source(&original.source) else {
                continue;
            };
            if source.project != anchor.project
                || source.session != anchor.session
                || source.message < anchor.message
            {
                continue;
            }
            // Equal ordinals retain the original inventory order.
            let slot = candidates
                .partition_point(|(entry, _)| entry.message <= source.message);
            if slot == count {
                continue;
            }
            if candidates.len() == count {
                candidates.pop();
            }
            candidates.insert(slot, (source, original.source.clone()));
        }
        if candidates
            .first()
            .is_none_or(|(_, source)| source != reference)
        {
            return Err(Error::Knowledge(knowledge::Error::NotFound));
        }
        // 整个范围先授权，不能先输出第一页再发现后续消息属于别的任务。
        for (_, source) in &candidates {
            self.store
                .check_original(principal, source)
                .map_err(bridge)?;
        }
        Ok(candidates)
    }
}

fn expand_reference(args: &Value) -> Result<knowledge::SourceRef> {
    if ["message", "tag", "start", "end", "drop"]
        .iter()
        .any(|key| args.get(*key).is_some())
    {
        return Err(Error::InvalidArguments("source不能混用其他选择器".into()));
    }
    Ok(serde_json::from_value(args["source"].clone())?)
}

fn message_page_limits(args: &Value) -> Result<(usize, usize, usize)> {
    let offset = page_number(args, "offset", 0)?;
    let limit = page_number(args, "limit", 4096)?;
    let count = page_number(args, "message_limit", 1)?;
    if !(1..=8192).contains(&limit) || !(1..=20).contains(&count) {
        return Err(Error::InvalidArguments("原文分页范围".into()));
    }
    Ok((offset, limit, count))
}

fn search_selection(
    selected: &[String],
    scope: String,
) -> knowledge::SearchSelection {
    knowledge::SearchSelection {
        from_ms: None,
        to_ms: None,
        kinds: (!selected.is_empty()).then(|| {
            selected
                .iter()
                .filter_map(|kind| match kind.as_str() {
                    "memory" => Some(knowledge::SearchKind::Memory),
                    "note" => Some(knowledge::SearchKind::Note),
                    "primer" => Some(knowledge::SearchKind::Primer),
                    _ => None,
                })
                .collect()
        }),
        note_scope: Some(scope),
    }
}
fn selected_sources(args: &Value) -> Vec<String> {
    args["sources"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
fn checked_message(payload: &str, source: &SourceRef) -> Result<Message> {
    let message: Message = serde_json::from_str(payload)?;
    if crate::context::digest(std::slice::from_ref(&message)) != source.digest {
        return Err(Error::Knowledge(knowledge::Error::Conflict));
    }
    Ok(message)
}
fn page_number(args: &Value, key: &str, default: u64) -> Result<usize> {
    usize::try_from(args[key].as_u64().unwrap_or(default))
        .map_err(|_| Error::InvalidArguments(format!("{key}超出平台范围")))
}
