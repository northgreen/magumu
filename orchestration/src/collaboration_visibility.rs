//! 共享来源权限判定；工作上下文与知识来源消费同一个当前成员事实。
use crate::{Id, Snapshot, collaboration::Principal};

impl Snapshot {
    pub(crate) fn collaboration_source_allowed(
        &self,
        agent: Id,
        session: Id,
        ordinal: usize,
    ) -> bool {
        let run = self
            .sessions
            .get(&session)
            .and_then(|session| session.messages.get(ordinal))
            .and_then(|message| message.run);
        if let Some(group) = run
            .and_then(|run| self.runs.get(&run))
            .and_then(|run| self.collaboration_task_link(run.task))
            .map(|link| link.group)
            && self
                .collaboration
                .require_member(
                    group,
                    &Principal::Agent {
                        agent,
                        run: run.unwrap(),
                    },
                )
                .is_err()
        {
            return false;
        }
        self.collaboration
            .origins
            .iter()
            .filter(|origin| {
                origin.session == session
                    && (origin.ordinal == ordinal
                        || run.is_some_and(|run| {
                            self.sessions
                                .get(&session)
                                .and_then(|session| {
                                    session.messages.get(origin.ordinal)
                                })
                                .is_some_and(|message| message.run == Some(run))
                        }))
            })
            .all(|origin| {
                self.collaboration
                    .require_member(
                        origin.group,
                        &Principal::Agent {
                            agent,
                            run: run.unwrap_or(0),
                        },
                    )
                    .is_ok()
            })
    }
}
