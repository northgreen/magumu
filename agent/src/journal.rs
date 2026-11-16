use crate::{Result, RunState, Snapshot, TaskState};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

/// Append-only business checkpoints. A final torn line is recoverable; corrupt
/// committed lines are errors. Never replay an unfinished tool on restart.
pub struct Journal {
    path: Option<PathBuf>,
    file: Option<File>,
}
impl Journal {
    pub fn memory() -> Self {
        Self {
            path: None,
            file: None,
        }
    }
    pub fn open(path: &Path) -> Result<(Self, Snapshot)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut snapshot = Snapshot::default();
        if path.exists() {
            let bytes = std::fs::read(path)?;
            let complete = bytes
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            for line in BufReader::new(&bytes[..complete]).lines() {
                let line = line?;
                if !line.is_empty() {
                    snapshot = serde_json::from_str(&line)?;
                }
            }
            if complete < bytes.len() {
                OpenOptions::new()
                    .write(true)
                    .open(path)?
                    .set_len(complete as u64)?;
            }
        }
        for task in snapshot.tasks.values_mut() {
            if matches!(
                task.state,
                TaskState::Running
                    | TaskState::AwaitingInput
                    | TaskState::Pausing
                    | TaskState::Cancelling
            ) {
                task.state = TaskState::Interrupted;
                task.revision += 1;
            }
        }
        for run in snapshot.runs.values_mut() {
            if !matches!(
                run.state,
                RunState::Completed
                    | RunState::Cancelled
                    | RunState::Failed
                    | RunState::Interrupted
            ) {
                run.state = RunState::Interrupted;
            }
        }
        for agent in snapshot.agents.values_mut() {
            agent.current = None;
            agent.queue.clear();
        }
        for interaction in snapshot.interactions.values_mut() {
            if interaction.answer.is_none() {
                interaction.expired = true;
            }
        }
        for tool in &mut snapshot.tools {
            if tool.state == "running" {
                tool.state = "interrupted".into();
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let mut journal = Self {
            path: Some(path.into()),
            file: Some(file),
        };
        journal.append(&snapshot)?;
        Ok((journal, snapshot))
    }
    pub fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        if let Some(file) = &mut self.file {
            serde_json::to_writer(&mut *file, snapshot)?;
            file.write_all(b"\n")?;
            file.sync_data()?;
        }
        Ok(())
    }
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}
