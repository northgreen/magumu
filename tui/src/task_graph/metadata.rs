//! 运行时元数据的类型化只读投影；Snapshot 保持状态与审查事实权威。
use magumu_session_api::{Snapshot, Task, TaskMetadata};

pub(super) struct Presentation {
    pub state: String,
    pub review: String,
    pub reason: String,
    pub details: String,
}

pub(super) fn project(snapshot: &Snapshot, task: &Task) -> Presentation {
    let mut view = Presentation {
        state: super::state(&task.state).into(),
        review: "人工审查".into(),
        reason: task
            .error
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "—".into()),
        details: String::new(),
    };
    let waiting = super::waiting::project(snapshot, task);
    if let Some((state, reason)) = &waiting {
        view.state = state.clone();
        view.reason = reason.clone();
    }
    let Some(metadata) = snapshot.task_metadata.get(&task.id) else {
        return view;
    };
    view.review = review_label(metadata);
    view.reason = metadata
        .review_blocked
        .as_deref()
        .or_else(|| metadata.stop.as_ref().map(|stop| stop.reason.as_str()))
        .or_else(|| waiting.as_ref().map(|(_, reason)| reason.as_str()))
        .or_else(|| metadata.reviews.last().map(|r| r.verdict.reason.as_str()))
        .unwrap_or(&view.reason)
        .to_string();
    view.details = details(metadata);
    view
}

fn review_label(meta: &TaskMetadata) -> String {
    let mut label = if meta.review_of.is_some() {
        "自动审查任务".into()
    } else if let Some(id) = meta.review_task {
        format!("自动审查中 #{id}")
    } else if let Some(review) = meta.reviews.last() {
        let history = if meta.artifact != Some(review.artifact) {
            "历史"
        } else {
            ""
        };
        format!(
            "{history}{}审查 · {}",
            if review.automatic { "自动" } else { "人工" },
            if review.verdict.accepted {
                "通过"
            } else {
                "驳回"
            },
        )
    } else {
        "人工审查".into()
    };
    if meta.shadow.is_some() {
        label.push_str(" · shadow");
    }
    label
}

fn details(meta: &TaskMetadata) -> String {
    let mut text = format!(
        "启动：{} · 暂停：{} · 集成：{}\n拆分父级：{:?} · 子任务：{:?}\n",
        meta.started,
        meta.paused,
        meta.integrating,
        meta.split_parent,
        meta.split_children,
    );
    if !meta.coverage.is_empty() {
        text.push_str(&format!("覆盖说明：{}\n", meta.coverage));
    }
    if let Some(reason) = &meta.review_blocked {
        text.push_str(&format!("审查阻塞：{reason}\n"));
    }
    if let Some(stop) = &meta.stop {
        text.push_str(&format!(
            "停止：{} · {}\n证据：{}\n",
            if stop.blocked { "阻塞" } else { "失败" },
            stop.reason,
            stop.evidence,
        ));
    }
    text.push_str(&reviews(meta));
    text.push_str(&shadow(meta));
    text
}

fn reviews(meta: &TaskMetadata) -> String {
    meta.reviews
        .iter()
        .rev()
        .take(16)
        .map(|review| {
            format!(
            "{}审查 · {} · reviewer {:?} · run {:?} · artifact {}\n原因：{}\n",
            if review.automatic { "自动" } else { "人工" },
            if review.verdict.accepted { "通过" } else { "驳回" },
            review.reviewer, review.run, review.artifact, review.verdict.reason,
        )
        })
        .collect()
}

fn shadow(meta: &TaskMetadata) -> String {
    let Some(shadow) = &meta.shadow else {
        return String::new();
    };
    format!(
        "shadow 原任务：{}\nshadow 验收：{}\nshadow 前置：{:?}\n\
         shadow 预算：{:?}\nshadow 用量：{:?}\n",
        shadow.title,
        shadow.acceptance,
        shadow.dependencies,
        shadow.budget,
        shadow.usage,
    )
}
