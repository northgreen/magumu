//! 将维护候选与 usage/handoff 原子发布；History 只存交接，不直接改会话投影
use super::{lease::check_lease, *};
use crate::mutations::{insert_draft, merge_in_transaction};
use crate::store::persist;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

impl KnowledgeStore {
    /// 所有候选先验证，再在同一事务内发布；过期租约或来源不能推进任何结果
    ///
    /// principal 是宿主主体，kind 必须匹配租约任务；now_ms 用于重验有效租约
    /// 同代次相同 holder/actions 的重交付幂等，差异为 Conflict
    /// 类型不匹配、CAS、授权、墓碑及 LeaseLost 均回滚本次所有 action
    pub fn publish(
        &self,
        principal: &str,
        kind: JobKind,
        mut publication: Publication,
        now_ms: u64,
    ) -> Result<()> {
        let mut db = self.db.borrow_mut();
        let tx =
            db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT payload FROM publications WHERE job=?1 AND generation=?2",
                params![publication.lease.job, publication.lease.generation],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            let existing: Publication = serde_json::from_str(&existing)?;
            self.authorize(&tx, principal, &existing.sources)?;
            if existing.lease.holder != publication.lease.holder
                || existing.actions != publication.actions
            {
                return Err(Error::Conflict);
            }
            return Ok(());
        }
        check_lease(&tx, &publication.lease, now_ms)?;
        if kind == JobKind::Historian && publication.actions.len() != 1 {
            return Err(Error::Invalid(
                "Historian不能发布空摘要或多个覆盖候选".into(),
            ));
        }
        if publication.lease.job != kind.key()
            || publication.actions.len() > 100
        {
            return Err(Error::Invalid("任务类型或发布数量无效".into()));
        }
        self.authorize(&tx, principal, &publication.sources)?;
        for action in &publication.actions {
            let sources = action_sources(&tx, action)?;
            self.authorize(&tx, principal, &sources)?;
            publication.sources.extend(sources);
        }
        for action in &publication.actions {
            self.validate_action(&tx, principal, &kind, action)?;
            self.apply_action(&tx, principal, action)?;
        }
        tx.execute(
            "INSERT INTO publications(job,generation,payload) VALUES(?1,?2,?3)",
            params![
                publication.lease.job,
                publication.lease.generation,
                serde_json::to_string(&publication)?
            ],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO maintenance_usage VALUES(?1,?2,?3,?4)",
            params![
                publication.lease.job,
                publication.lease.generation,
                publication.usage.input_tokens,
                publication.usage.output_tokens
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn validate_action(
        &self,
        tx: &Transaction<'_>,
        principal: &str,
        kind: &JobKind,
        action: &MaintenanceAction,
    ) -> Result<()> {
        match (kind, action) {
            (
                JobKind::EvaluateNotes,
                MaintenanceAction::ScheduleCondition {
                    id,
                    revision,
                    next_check_ms,
                },
            ) => {
                let entry = self.checked(tx, principal, *id, *revision)?;
                if entry.state != EntryState::Pending
                    || *next_check_ms > i64::MAX as u64
                {
                    return Err(Error::Conflict);
                }
                Ok(())
            }
            (
                JobKind::Verify,
                MaintenanceAction::Verify {
                    id,
                    revision,
                    evidence,
                },
            ) => {
                self.checked(tx, principal, *id, *revision)?;
                require_evidence(evidence)
            }
            (
                JobKind::Verify,
                MaintenanceAction::Expire {
                    id,
                    revision,
                    reason,
                },
            ) => {
                self.checked(tx, principal, *id, *revision)?;
                require_evidence(reason)
            }
            (
                JobKind::Deduplicate,
                MaintenanceAction::Deduplicate { originals, draft },
            ) => self.validate_merge(tx, principal, originals, draft),
            (JobKind::ExtractPrimer, MaintenanceAction::Primer(draft)) => {
                if !matches!(&draft.kind, EntryKind::Primer { question } if !question.trim().is_empty())
                {
                    return Err(Error::Invalid(
                        "primer需问题和证据锚点".into(),
                    ));
                }
                self.validate_draft(tx, principal, draft)
            }
            (
                JobKind::EvaluateNotes,
                MaintenanceAction::Surface {
                    id,
                    revision,
                    evidence,
                },
            ) => {
                let entry = self.checked(tx, principal, *id, *revision)?;
                if entry.state != EntryState::Pending {
                    return Err(Error::Conflict);
                }
                if !matches!(
                    entry.kind,
                    EntryKind::Note {
                        condition: Some(_),
                        ..
                    }
                ) {
                    return Err(Error::Invalid("仅smart note可surface".into()));
                }
                require_evidence(evidence)
            }
            (
                JobKind::Historian,
                MaintenanceAction::History {
                    prefix,
                    compartments,
                },
            ) => {
                self.authorize(tx, principal, &prefix.sources)?;
                validate_history(prefix, compartments)
            }
            _ => Err(Error::Denied),
        }
    }

    fn validate_merge(
        &self,
        tx: &Transaction<'_>,
        principal: &str,
        originals: &[(u64, u64)],
        draft: &Draft,
    ) -> Result<()> {
        if originals.len() < 2 || !matches!(draft.kind, EntryKind::Memory(_)) {
            return Err(Error::Invalid("去重需至少两个事实".into()));
        }
        let mut ids = std::collections::BTreeSet::new();
        for (id, revision) in originals {
            let entry = self.checked(tx, principal, *id, *revision)?;
            if !ids.insert(*id) || !matches!(entry.kind, EntryKind::Memory(_)) {
                return Err(Error::Invalid("去重身份重复或非事实".into()));
            }
        }
        self.validate_draft(tx, principal, draft)
    }

    fn apply_action(
        &self,
        tx: &Transaction<'_>,
        principal: &str,
        action: &MaintenanceAction,
    ) -> Result<()> {
        match action {
            MaintenanceAction::ScheduleCondition {
                id,
                revision,
                next_check_ms,
            } => {
                self.checked(tx, principal, *id, *revision)?;
                tx.execute(
                    "INSERT OR REPLACE INTO condition_checks VALUES(?1,?2,?3)",
                    rusqlite::params![id, revision, next_check_ms],
                )?;
                Ok(())
            }
            MaintenanceAction::Verify {
                id,
                revision,
                evidence,
            } => {
                let mut entry = self.checked(tx, principal, *id, *revision)?;
                entry.verification = Verification::Verified {
                    evidence: evidence.clone(),
                };
                entry.revision += 1;
                persist(tx, &entry)
            }
            MaintenanceAction::Expire {
                id,
                revision,
                reason,
            } => {
                let mut entry = self.checked(tx, principal, *id, *revision)?;
                entry.verification = Verification::Stale {
                    reason: reason.clone(),
                };
                entry.revision += 1;
                persist(tx, &entry)
            }
            MaintenanceAction::Surface {
                id,
                revision,
                evidence,
            } => {
                let mut entry = self.checked(tx, principal, *id, *revision)?;
                entry.state = EntryState::Ready;
                entry.verification = Verification::Verified {
                    evidence: evidence.clone(),
                };
                entry.revision += 1;
                persist(tx, &entry)
            }
            MaintenanceAction::Primer(draft) => {
                insert_draft(tx, draft).map(|_| ())
            }
            MaintenanceAction::Deduplicate { originals, draft } => {
                merge_in_transaction(
                    self,
                    tx,
                    principal,
                    originals,
                    draft.clone(),
                )
                .map(|_| ())
            }
            MaintenanceAction::History { .. } => Ok(()),
        }
    }
}

fn action_sources(
    db: &rusqlite::Connection,
    action: &MaintenanceAction,
) -> Result<Vec<SourceRef>> {
    match action {
        MaintenanceAction::Verify { id, .. }
        | MaintenanceAction::ScheduleCondition { id, .. }
        | MaintenanceAction::Expire { id, .. }
        | MaintenanceAction::Surface { id, .. } => {
            Ok(crate::store::load(db, *id)?.sources)
        }
        MaintenanceAction::Deduplicate { originals, draft } => {
            let mut sources = draft.sources.clone();
            for (id, _) in originals {
                sources.extend(crate::store::load(db, *id)?.sources);
            }
            Ok(sources)
        }
        MaintenanceAction::Primer(draft) => Ok(draft.sources.clone()),
        MaintenanceAction::History { prefix, .. } => Ok(prefix.sources.clone()),
    }
}

fn require_evidence(evidence: &str) -> Result<()> {
    if evidence.trim().is_empty() || evidence.len() > 262_144 {
        return Err(Error::Invalid("维护结果需要有界非空证据".into()));
    }
    Ok(())
}
fn validate_history(
    prefix: &ClosedPrefix,
    compartments: &[Compartment],
) -> Result<()> {
    if prefix.sources.is_empty()
        || prefix.text.trim().is_empty()
        || prefix.text.len() > 1_048_576
        || compartments.is_empty()
        || compartments.len() > 4
    {
        return Err(Error::Invalid("闭合前缀或分层摘要数量无效".into()));
    }
    let mut levels = std::collections::BTreeSet::new();
    for compartment in compartments {
        require_evidence(&compartment.summary)?;
        if !(1..=4).contains(&compartment.level)
            || !levels.insert(compartment.level)
            || compartment.sources != prefix.sources
        {
            return Err(Error::Invalid("摘要层级或原始来源不一致".into()));
        }
    }
    Ok(())
}
