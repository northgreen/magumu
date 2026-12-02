//! 稳定来源登记与分页读取；宿主先授权会话，本模块再校验身份、墓碑与原文摘要值
use super::*;

impl RecoveryState {
    /// 原子登记 session 的追加消息；已有来源发生变更时返回 SourceChanged
    ///
    /// 先在候选上完成全部校验再替换 self，不在失败时留下半份来源表
    pub fn synchronize(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()> {
        let mut candidate = self.clone();
        candidate.append_sources(session, messages)?;
        *self = candidate;
        Ok(())
    }

    fn append_sources(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()> {
        let mut previous = 0;
        for (index, entry) in self.sources.iter().enumerate() {
            if entry.ordinal != index
                || entry.reference.message <= previous
                || entry.reference.message > self.next_message
                || entry.reference.session != session
                || entry.reference.project != self.project
            {
                return Err(RecoveryError::SourceChanged);
            }
            previous = entry.reference.message;
            let message = messages
                .get(entry.ordinal)
                .ok_or(RecoveryError::MissingSource)?;
            if entry.reference.digest != message_digest(message) {
                return Err(RecoveryError::SourceChanged);
            }
        }
        for (ordinal, message) in
            messages.iter().enumerate().skip(self.sources.len())
        {
            let call = self.call_owner(messages, ordinal)?;
            self.next_message = self
                .next_message
                .checked_add(1)
                .ok_or(RecoveryError::SourceChanged)?;
            self.sources.push(SourceEntry {
                ordinal,
                reference: SourceRef {
                    project: self.project.clone(),
                    session,
                    message: self.next_message,
                    part: SourcePart::Message,
                    call,
                    digest: message_digest(message),
                },
            });
        }
        Ok(())
    }

    fn call_owner(
        &self,
        messages: &[Message],
        ordinal: usize,
    ) -> RecoveryResult<Option<SourceCall>> {
        let message = &messages[ordinal];
        let Some(id) = &message.call_id else {
            return Ok(None);
        };
        for index in (0..ordinal).rev() {
            let owner = &messages[index];
            if owner.run != message.run {
                continue;
            }
            let slots: Vec<_> = owner
                .calls
                .iter()
                .enumerate()
                .filter(|(_, call)| call.id == *id)
                .collect();
            if slots.is_empty() {
                continue;
            }
            if slots.len() != 1
                || messages[index + 1..ordinal].iter().any(|result| {
                    result.run == message.run
                        && result.call_id.as_ref() == Some(id)
                })
            {
                return Err(RecoveryError::SourceChanged);
            }
            return Ok(Some(SourceCall {
                owner: self.sources[index].reference.message,
                slot: slots[0].0,
                provider_id: id.clone(),
            }));
        }
        Err(RecoveryError::MissingSource)
    }

    /// 将精确 source 定位到 messages 的 ordinal，不用正文或供应商 call_id 猜测
    ///
    /// 墓碑为 SourceDeleted，身份缺失为 MissingSource，摘要/调用锚点变更为 SourceChanged
    pub fn locate(
        &self,
        source: &SourceRef,
        messages: &[Message],
    ) -> RecoveryResult<usize> {
        if self.deleted_sources.contains(&source.message) {
            return Err(RecoveryError::SourceDeleted);
        }
        let index = self
            .sources
            .binary_search_by_key(&source.message, |entry| {
                entry.reference.message
            })
            .map_err(|_| RecoveryError::MissingSource)?;
        let entry = &self.sources[index];
        if entry.reference.session != source.session
            || entry.reference.project != source.project
        {
            return Err(RecoveryError::MissingSource);
        }
        let message = messages
            .get(entry.ordinal)
            .ok_or(RecoveryError::MissingSource)?;
        if entry.reference.digest != source.digest
            || message_digest(message) != source.digest
            || entry.reference.call != source.call
        {
            return Err(RecoveryError::SourceChanged);
        }
        if let SourcePart::Call { slot } = source.part
            && slot >= message.calls.len()
        {
            return Err(RecoveryError::MissingSource);
        }
        Ok(entry.ordinal)
    }

    /// 按 Unicode 标量分页，页大小有界；绝不按相似正文或 call_id 搜索。
    /// offset/limit 以字符计，limit 必须为 1..=8192；越界为 InvalidPage
    /// 完整消息/调用以 JSON 文本返回，Content 返回原正文；不修改投影保护
    pub fn expand(
        &self,
        messages: &[Message],
        source: &SourceRef,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourcePage> {
        if limit == 0 || limit > 8192 {
            return Err(RecoveryError::InvalidPage);
        }
        let ordinal = self.locate(source, messages)?;
        let message = &messages[ordinal];
        let text = match source.part {
            SourcePart::Content => message.content.clone(),
            SourcePart::Call { slot } => {
                serde_json::to_string(&message.calls[slot])
                    .map_err(|_| RecoveryError::SourceChanged)?
            }
            SourcePart::Message => serde_json::to_string(message)
                .map_err(|_| RecoveryError::SourceChanged)?,
        };
        page(source.clone(), ordinal, text, offset, limit)
    }

    /// 本地历史检索接点：调用者先授权整个 Session，再调用此纯索引视图。
    /// 仅返回已退出投影的原文；知识/FTS提供者可以复用同一个 HistoryHit。
    pub fn search(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
    ) -> Vec<HistoryHit> {
        self.search_filtered(messages, query, limit.min(50), |_, _| true)
    }

    /// 宿主约束在候选截断前执行，避免未授权/日期不匹配行吞掉分页名额。
    /// 本地扫描仍校验墓碑、稳定身份和原文digest，不产生持久副作用。
    pub(crate) fn search_filtered(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
        eligible: impl Fn(usize, &Message) -> bool,
    ) -> Vec<HistoryHit> {
        if query.trim().is_empty() {
            return vec![];
        }
        let query = query.to_lowercase();
        let visible = self.visible_message_ids();
        self.sources
            .iter()
            .filter_map(|entry| {
                if visible.contains(&entry.reference.message) {
                    return None;
                }
                // 与 expand 共用墓碑、身份与摘要值校验，再读取 preview 正文。
                self.locate(&entry.reference, messages).ok()?;
                let message = messages.get(entry.ordinal)?;
                if !eligible(entry.ordinal, message)
                    || !message.content.to_lowercase().contains(&query)
                {
                    return None;
                }
                Some(HistoryHit {
                    source: entry.reference.clone(),
                    ordinal: entry.ordinal,
                    preview: message.content.chars().take(256).collect(),
                })
            })
            .take(limit.min(10051))
            .collect()
    }

    /// 页预算覆盖整个范围而不是每条消息，续页锚点仍是稳定身份。
    /// count 为 1..=20，limit 为 1..=8192；offset 只应用于首条
    /// 任一来源/页失败返回明确 RecoveryError，不返回含糊的部分成功
    pub fn expand_range(
        &self,
        messages: &[Message],
        source: &SourceRef,
        count: usize,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourceRangePage> {
        if count == 0 || count > 20 || limit == 0 || limit > 8192 {
            return Err(RecoveryError::InvalidPage);
        }
        let start = self.locate(source, messages)?;
        let end = start.saturating_add(count).min(self.sources.len());
        let mut output = SourceRangePage {
            pages: vec![],
            next_source: None,
            next_offset: 0,
        };
        let mut remaining = limit;
        for index in start..end {
            let mut reference = self.sources[index].reference.clone();
            reference.part = source.part.clone();
            let offset = if index == start { offset } else { 0 };
            if remaining == 0 {
                output.next_source = Some(reference);
                return Ok(output);
            }
            let page = self.expand(messages, &reference, offset, remaining)?;
            remaining -= page.text.chars().count();
            let continuation = page.next_offset;
            output.pages.push(page);
            if let Some(offset) = continuation {
                output.next_source = Some(reference);
                output.next_offset = offset;
                return Ok(output);
            }
        }
        Ok(output)
    }
}

fn page(
    source: SourceRef,
    ordinal: usize,
    text: String,
    offset: usize,
    limit: usize,
) -> RecoveryResult<SourcePage> {
    let total_chars = text.chars().count();
    if offset > total_chars {
        return Err(RecoveryError::InvalidPage);
    }
    let text: String = text.chars().skip(offset).take(limit).collect();
    let end = offset + text.chars().count();
    Ok(SourcePage {
        source,
        ordinal,
        text,
        offset,
        total_chars,
        next_offset: (end < total_chars).then_some(end),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarized_sources_are_searchable_but_visible_tail_is_not() {
        let mut session = Session {
            id: 1,
            messages: vec![
                Message::text("assistant", "needle archived"),
                Message::text("user", "needle visible"),
            ],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState {
                next_message: 900,
                ..Default::default()
            },
        };
        session.messages[0].recorded_at_ms = Some(10);
        synchronize(&mut session).unwrap();
        session.summaries.push(crate::Summary {
            start: 0,
            end: 1,
            source_digest: crate::digest(&session.messages[..1]),
            text: "摘要不是原文".into(),
            generator: "test".into(),
            active: true,
        });
        let projected = crate::ContextBuilder {
            limit: 10000,
            output_reserve: 1000,
            margin: 512,
        }
        .materialize(
            &session,
            "system",
            "runtime",
            &[],
            &crate::DemoModel,
            "test",
        )
        .unwrap();
        assert!(projected.messages[1].content.contains("start=901 end=901"));
        session.recovery.materialized = Some(projected.materialization);
        let hits = session.recovery.search(&session.messages, "needle", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].ordinal, 0);
        assert_eq!(hits[0].source, session.recovery.sources[0].reference);
        let missing_date = session.recovery.search_filtered(
            &session.messages,
            "needle",
            10,
            |_, message| message.recorded_at_ms == Some(11),
        );
        assert!(missing_date.is_empty());
        assert_eq!(session.messages[0].content, "needle archived");
    }
}
