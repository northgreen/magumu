//! Deterministic owned facts; no network, models or user files are consulted.

use super::{Result, failure};
use magumu_session_api::{Agent, Message, Session, Snapshot};
use std::{collections::BTreeMap, path::Path};

pub(super) const CODE_LINES: [usize; 2] = [32, 1024];
pub(super) const WIDTH: u16 = 120;
pub(super) const HEIGHT: u16 = 40;

pub(super) fn marker(round: usize, lines: usize) -> String {
    format!("RENDER_{lines:04}_{round:04}")
}

pub(super) fn snapshot(
    directory: &Path,
    round: usize,
    lines: usize,
) -> Result<Snapshot> {
    let agent = Agent {
        backend: None,
        id: 1,
        name: "render-baseline".into(),
        role: "reviewer".into(),
        model: "demo".into(),
        workspace: directory.canonicalize().map_err(failure)?,
        session: 2,
        current: None,
        queue: vec![],
        revision: 1,
        enabled: true,
    };
    Ok(Snapshot {
        sequence: 1,
        next_id: 2,
        agents: BTreeMap::from([(1, agent)]),
        sessions: BTreeMap::from([(
            2,
            Session {
                recovery: Default::default(),
                id: 2,
                messages: vec![Message::text(
                    "assistant",
                    markdown(round, lines),
                )],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 1,
            },
        )]),
        ..Snapshot::default()
    })
}

/// Clone and invalidate in the reset phase; Prepare receives complete facts.
pub(super) fn changed(
    template: &Snapshot,
    round: usize,
    lines: usize,
) -> Result<Snapshot> {
    let mut snapshot = template.clone();
    snapshot.sequence += round as u64 + lines as u64;
    let session = snapshot
        .sessions
        .get_mut(&2)
        .ok_or_else(|| failure("render fixture lost session 2"))?;
    session.messages = vec![Message::text("assistant", markdown(round, lines))];
    session.context_revision = round as u64 + 1;
    Ok(snapshot)
}

fn markdown(round: usize, lines: usize) -> String {
    let mut text = format!(
        "# Markdown baseline {round:04}\n\n\
         **Strong** and *emphasis* with 中文 and `inline`.\n\n\
         - [x] fixed task\n- [ ] pending task\n\n\
         | key | value |\n| --- | --- |\n| baseline | 2026 |\n\n\
         ```rust\n",
    );
    for line in 0..lines {
        text.push_str(&format!(
            "let value_{line:04} = {line:04}; // sample {round:04}\n",
        ));
    }
    text.push_str(&format!("```\n\n{}\n", marker(round, lines)));
    text
}
