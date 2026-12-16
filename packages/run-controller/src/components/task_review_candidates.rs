use crate::{Application, Error, Id, Result};
use composition_compat::component_interface;
use magumu_tasks::ReviewInput;

const INTERFACE: &str = "agent.task_review_candidates/v1";

#[derive(composition_host::Component)]
struct TaskReviewCandidates {}

#[component_interface(
    namespace = "agent",
    name = "task_review_candidates",
    version = 1
)]
impl TaskReviewCandidates {
    /// Select eligible IDs in the order of the host's review inputs.
    pub fn select(
        &self,
        reviews: Vec<ReviewInput>,
    ) -> composition_compat::Result<Vec<Id>> {
        Ok(eligible(&reviews).collect())
    }
}

fn eligible(reviews: &[ReviewInput]) -> impl Iterator<Item = Id> + '_ {
    reviews
        .iter()
        .filter(|review| review.eligible())
        .map(|review| review.task)
}

pub(crate) async fn install(application: &Application) -> Result<()> {
    application
        .install::<TaskReviewCandidates>(TaskReviewCandidatesInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}

pub(super) async fn select(
    application: &Application,
    reviews: Vec<ReviewInput>,
) -> Result<Vec<Id>> {
    if reviews.is_empty() {
        return Ok(vec![]);
    }
    let scope = application
        .scope_root("task.review_candidates", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = select_in(scope.context(), reviews).await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|selected| cleanup.map(|()| selected))
}

async fn select_in(
    context: composition_compat::GuestContext,
    reviews: Vec<ReviewInput>,
) -> Result<Vec<Id>> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client =
        TaskReviewCandidatesClient::new(object, context).map_err(bridge)?;
    // A replacement may defer an eligible review, but cannot widen admission.
    let mut allowed = eligible(&reviews).collect::<Vec<_>>().into_iter();
    let selected = client.select(reviews).await.map_err(bridge)?;
    if selected.iter().any(|id| !allowed.any(|task| task == *id)) {
        return Err(Error::Protocol("审查候选必须为合格任务的有序子集".into()));
    }
    Ok(selected)
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("任务审查候选组件：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Execution, Snapshot, Task, TaskState};
    use magumu_session_api::{
        ApprovalScope, ReviewBinding,
        collaboration::{Principal, TaskLink},
    };

    fn task(id: Id, state: TaskState) -> Task {
        Task {
            execution: Execution {
                id,
                assigned: Some(id),
                state,
                title: String::new(),
                blocks: vec![],
                revision: 0,
                lease: 1,
                attempts: vec![],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: Default::default(),
            },
            acceptance: String::new(),
            parent: None,
            dependencies: vec![],
            budget: Default::default(),
            usage: Default::default(),
            completion: None,
        }
    }

    fn gate_combinations() -> Snapshot {
        let mut snapshot = Snapshot::default();
        for mask in (0..64_u64).rev() {
            let id = mask + 1;
            let flag = |bit| mask & (1_u64 << bit) != 0_u64;
            let state = if flag(0) {
                TaskState::AwaitingReview
            } else {
                TaskState::Completed
            };
            snapshot.tasks.insert(id, task(id, state));
            snapshot
                .approval
                .settings_mut(&ApprovalScope::Agent(id))
                .yolo = Some(flag(1));
            snapshot.collaboration.tasks.push(TaskLink {
                group: 200,
                task: id,
                source: 201,
                author: Principal::User,
                reviewer: flag(2).then_some(202),
            });
            if flag(3) || flag(4) || flag(5) {
                let metadata = snapshot.task_metadata.entry(id).or_default();
                metadata.review_task = flag(3).then_some(203);
                metadata.review_of = flag(4).then_some(ReviewBinding {
                    task: 204,
                    artifact: 1,
                    executor: 202,
                });
                metadata.review_blocked = flag(5).then(String::new);
            }
        }
        snapshot
    }

    #[tokio::test]
    async fn managed_task_review_candidates_match_domain_selection() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let snapshot = gate_combinations();
                let expected = magumu_tasks::review_candidates(&snapshot);
                assert_eq!(expected, [4, 6, 8]);
                let application = Application::new();
                application.start().await.unwrap();
                install(&application).await.unwrap();
                let actual = select(
                    &application,
                    magumu_tasks::review_inputs(&snapshot).collect(),
                )
                .await
                .unwrap();
                assert_eq!(actual, expected);
                application.shutdown().await.unwrap();
            })
            .await;
    }
}
