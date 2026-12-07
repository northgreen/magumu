use crate::coordinator::Engine;
use crate::*;
pub(crate) use magumu_tasks::TaskBudgetExt;

impl Engine {
    pub(crate) fn admit_task_model(
        &mut self,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> Result<Option<usize>> {
        self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if control.cancel.is_cancelled() || control.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let owner = self.task_budget_owner(run)?;
        let root = self.snapshot.runs.get(&owner).ok_or(Error::Cancelled)?;
        if !matches!(root.subject, ExecutionSubject::Task(_)) {
            return Ok(output);
        }
        let task = self
            .snapshot
            .tasks
            .get(&root.task)
            .ok_or(Error::Cancelled)?;
        if task.lease != root.lease
            || task.assigned != Some(root.agent)
            || task.completion.is_some()
        {
            return Err(Error::Cancelled);
        }
        let decision = magumu_tasks::admit_task_model(
            &self.snapshot,
            root.task,
            input,
            output,
            retry,
        )?;
        let value = decision.apply_to(&mut self.snapshot)?;
        self.publish(EventKind::Changed);
        Ok(value)
    }

    pub(crate) fn admit_task_tool(&mut self, run: Id) -> Result<()> {
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        if execution.lease
            != self
                .snapshot
                .execution(execution.task)
                .ok_or(Error::Cancelled)?
                .lease
        {
            return Err(Error::Cancelled);
        }
        let owner = self.task_budget_owner(run)?;
        let root = self.snapshot.runs.get(&owner).ok_or(Error::Cancelled)?;
        if !matches!(root.subject, ExecutionSubject::Task(_)) {
            return Ok(());
        }
        let task = self
            .snapshot
            .tasks
            .get(&root.task)
            .ok_or(Error::Cancelled)?;
        if task.lease != root.lease || task.completion.is_some() {
            return Err(Error::Cancelled);
        }
        let decision =
            magumu_tasks::admit_task_tool(&self.snapshot, root.task)?;
        decision.apply_to(&mut self.snapshot)?;
        self.publish(EventKind::Changed);
        Ok(())
    }

    fn task_budget_owner(&self, run: Id) -> Result<Id> {
        let mut owner = run;
        while let Some(domain) = self.snapshot.subagents.get(&owner) {
            let Some(parent) = domain.parent_run else {
                break;
            };
            owner = parent;
        }
        self.snapshot.runs.get(&owner).ok_or(Error::Cancelled)?;
        Ok(owner)
    }
}
