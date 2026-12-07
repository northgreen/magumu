use crate::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct TaskChange {
    revision: u64,
    lease: u64,
    task: Option<Task>,
    metadata: Option<TaskMetadata>,
}

#[derive(Clone, Debug)]
struct QueueChange {
    revision: u64,
    remove: Id,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RunRead {
    agent: Id,
    task: Id,
    lease: u64,
    subject: ExecutionSubject,
    state: RunState,
}

impl From<&Run> for RunRead {
    fn from(run: &Run) -> Self {
        Self {
            agent: run.agent,
            task: run.task,
            lease: run.lease,
            subject: run.subject,
            state: run.state.clone(),
        }
    }
}

/// Task-local candidate and effects, guarded by its source version.
#[derive(Clone, Debug)]
pub struct TaskDecision<T> {
    /// Source journal sequence; application never advances this counter.
    pub expected_sequence: u64,
    /// Operation result.
    pub value: T,
    /// Consume only after successful application.
    pub cancel: Vec<CancelRequest>,
    /// Consume only after successful application.
    pub publish: Vec<PublishRequest>,
    tasks: BTreeMap<Id, TaskChange>,
    queues: BTreeMap<Id, QueueChange>,
    graph_size: Option<usize>,
    runs: BTreeMap<Id, RunRead>,
    pub(crate) review_source: Option<crate::review_plan::ReviewRead>,
}

impl<T> TaskDecision<T> {
    pub(crate) fn changed(snapshot: &Snapshot, value: T) -> Self {
        Self {
            expected_sequence: snapshot.sequence,
            value,
            cancel: Vec::new(),
            publish: vec![PublishRequest::Changed],
            tasks: BTreeMap::new(),
            queues: BTreeMap::new(),
            graph_size: None,
            runs: BTreeMap::new(),
            review_source: None,
        }
    }

    fn touch(&mut self, s: &Snapshot, id: Id) -> &mut TaskChange {
        self.tasks.entry(id).or_insert_with(|| TaskChange {
            revision: s.tasks[&id].revision,
            lease: s.tasks[&id].lease,
            task: None,
            metadata: None,
        })
    }

    pub(crate) fn task_mut(&mut self, s: &Snapshot, id: Id) -> &mut Task {
        self.touch(s, id)
            .task
            .get_or_insert_with(|| s.tasks[&id].clone())
    }

    pub(crate) fn guard(&mut self, s: &Snapshot, id: Id) {
        self.touch(s, id);
    }

    pub(crate) fn guard_graph(&mut self, s: &Snapshot) {
        self.graph_size = Some(s.tasks.len());
        for id in s.tasks.keys() {
            self.guard(s, *id);
        }
    }

    pub(crate) fn guard_run(&mut self, s: &Snapshot, id: Id) {
        self.runs.insert(id, RunRead::from(&s.runs[&id]));
    }

    pub(crate) fn metadata_mut(
        &mut self,
        s: &Snapshot,
        id: Id,
    ) -> &mut TaskMetadata {
        self.touch(s, id).metadata.get_or_insert_with(|| {
            s.task_metadata.get(&id).cloned().unwrap_or_default()
        })
    }

    pub(crate) fn remove_from_queues(&mut self, s: &Snapshot, task: Id) {
        for (id, agent) in &s.agents {
            if agent.queue.contains(&task) {
                self.queues.insert(
                    *id,
                    QueueChange {
                        revision: agent.revision,
                        remove: task,
                    },
                );
            }
        }
    }

    pub(crate) fn map<U>(self, value: U) -> TaskDecision<U> {
        TaskDecision {
            expected_sequence: self.expected_sequence,
            value,
            cancel: self.cancel,
            publish: self.publish,
            tasks: self.tasks,
            queues: self.queues,
            graph_size: self.graph_size,
            runs: self.runs,
            review_source: self.review_source,
        }
    }

    /// Validate every touched identity before writing any task-local change.
    /// Unrelated session, message and collaboration storage is never replaced.
    /// The host performs cancellation/publication only after this succeeds.
    pub fn apply_to(self, snapshot: &mut Snapshot) -> Result<T> {
        self.check(snapshot)?;
        for (id, change) in self.tasks {
            if let Some(mut task) = change.task {
                if task.revision == change.revision {
                    task.revision += 1;
                }
                snapshot.tasks.insert(id, task);
            } else if change.metadata.is_some() {
                snapshot.tasks.get_mut(&id).unwrap().revision += 1;
            }
            if let Some(metadata) = change.metadata {
                snapshot.task_metadata.insert(id, metadata);
            }
        }
        for (id, change) in self.queues {
            snapshot
                .agents
                .get_mut(&id)
                .unwrap()
                .queue
                .retain(|task| *task != change.remove);
        }
        Ok(self.value)
    }

    fn check(&self, s: &Snapshot) -> Result<()> {
        if let Some(source) = &self.review_source {
            source.check(s)?;
        }
        if s.sequence != self.expected_sequence {
            return Err(invalid("任务候选序列已失效"));
        }
        if self.graph_size.is_some_and(|size| s.tasks.len() != size) {
            return Err(invalid("任务图身份集合已失效"));
        }
        for (id, expected) in &self.runs {
            if s.runs
                .get(id)
                .is_none_or(|run| RunRead::from(run) != *expected)
            {
                return Err(invalid("任务运行读取事实已失效"));
            }
        }
        for (id, change) in &self.tasks {
            if change.revision == u64::MAX
                && (change.task.is_some() || change.metadata.is_some())
            {
                return Err(invalid("任务候选版本溢出"));
            }
            if s.tasks.get(id).is_none_or(|task| {
                task.revision != change.revision || task.lease != change.lease
            }) {
                return Err(invalid("任务候选版本已失效"));
            }
        }
        for (id, change) in &self.queues {
            if s.agents
                .get(id)
                .is_none_or(|a| a.revision != change.revision)
            {
                return Err(invalid("任务队列版本已失效"));
            }
        }
        Ok(())
    }
}
