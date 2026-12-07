use crate::*;

/// Budget normalization at task creation.
pub trait TaskBudgetExt: Sized {
    /// Freeze the default model request limit and reject zero limits.
    fn freeze(self, max_steps: Option<usize>) -> Result<Self>;
}

impl TaskBudgetExt for TaskBudget {
    fn freeze(mut self, max_steps: Option<usize>) -> Result<Self> {
        self.max_model_requests = self
            .max_model_requests
            .or(max_steps.map(|steps| steps as u64));
        if [
            self.max_model_requests,
            self.max_input_tokens,
            self.max_output_tokens,
            self.max_tool_calls,
        ]
        .into_iter()
        .flatten()
        .any(|value| value == 0)
        {
            return Err(Failure::InvalidArguments(
                "任务预算必须为正整数".into(),
            ));
        }
        Ok(self)
    }
}

fn add(
    value: u64,
    increment: u64,
    limit: Option<u64>,
    dimension: TaskBudgetDimension,
) -> Result<u64> {
    value
        .checked_add(increment)
        .filter(|total| limit.is_none_or(|limit| *total <= limit))
        .ok_or(Failure::TaskBudgetExceeded(dimension))
}

/// Reserve a model attempt across all ancestors after host Run admission.
/// The host resolves internal subdomains to their explicit owner first.
pub fn admit_task_model(
    snapshot: &Snapshot,
    task: Id,
    input: u64,
    output: Option<usize>,
    retry: bool,
) -> Result<TaskDecision<Option<usize>>> {
    let chain = snapshot.task_budget_chain(task)?;
    let output = output_limit(snapshot, &chain, output, retry)?;
    let changes = chain
        .into_iter()
        .map(|id| {
            let task = &snapshot.tasks[&id];
            let budget = &task.budget;
            let usage = &task.usage;
            Ok((
                id,
                TaskUsage {
                    model_requests: add(
                        usage.model_requests,
                        1,
                        budget.max_model_requests,
                        TaskBudgetDimension::ModelRequests,
                    )?,
                    input_tokens: add(
                        usage.input_tokens,
                        input,
                        budget.max_input_tokens,
                        TaskBudgetDimension::InputTokens,
                    )?,
                    output_tokens: add(
                        usage.output_tokens,
                        output.unwrap_or(0) as u64,
                        budget.max_output_tokens,
                        TaskBudgetDimension::OutputTokens,
                    )?,
                    tool_calls: usage.tool_calls,
                },
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut candidate = TaskDecision::changed(snapshot, output);
    for (id, usage) in changes {
        let task = candidate.task_mut(snapshot, id);
        task.usage = usage;
        task.revision += 1;
    }
    Ok(candidate)
}

fn output_limit(
    s: &Snapshot,
    chain: &[Id],
    mut output: Option<usize>,
    retry: bool,
) -> Result<Option<usize>> {
    for id in chain {
        let task = &s.tasks[id];
        let Some(limit) = task.budget.max_output_tokens else {
            continue;
        };
        let remaining = limit.saturating_sub(task.usage.output_tokens);
        if remaining == 0
            || (retry && output.is_some_and(|cap| cap as u64 > remaining))
        {
            return Err(Failure::TaskBudgetExceeded(
                TaskBudgetDimension::OutputTokens,
            ));
        }
        output = Some(
            output
                .unwrap_or(usize::MAX)
                .min(usize::try_from(remaining).unwrap_or(usize::MAX)),
        );
    }
    Ok(output)
}

/// Reserve one tool invocation atomically across every budget ancestor.
pub fn admit_task_tool(
    snapshot: &Snapshot,
    task: Id,
) -> Result<TaskDecision<()>> {
    let changes = snapshot
        .task_budget_chain(task)?
        .into_iter()
        .map(|id| {
            let t = &snapshot.tasks[&id];
            add(
                t.usage.tool_calls,
                1,
                t.budget.max_tool_calls,
                TaskBudgetDimension::ToolCalls,
            )
            .map(|count| (id, count))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut candidate = TaskDecision::changed(snapshot, ());
    for (id, count) in changes {
        let t = candidate.task_mut(snapshot, id);
        t.usage.tool_calls = count;
        t.revision += 1;
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn addition_never_wraps(a: u64, b: u64) {
            let actual = add(a, b, None, TaskBudgetDimension::ToolCalls);
            prop_assert_eq!(actual.ok(), a.checked_add(b));
        }

        #[test]
        fn admission_respects_limit(a: u64, b: u64, limit: u64) {
            let actual = add(a, b, Some(limit),
                TaskBudgetDimension::InputTokens);
            prop_assert_eq!(actual.ok(),
                a.checked_add(b).filter(|total| *total <= limit));
        }
    }
}
