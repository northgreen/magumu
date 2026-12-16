//! Session、Run、恢复及物化字段各自拥有独立磁盘行。
use super::super::store::{Reader, SESSION_MESSAGES, Writer};
use crate::{Id, Result, Run, Session};
use magumu_session_api::{ContextMaterialization, RecoveryState};

macro_rules! run_scalars {
    ($apply:ident) => {
        $apply!(
            id,
            agent,
            task,
            subject,
            lease,
            state,
            prompt,
            text,
            error,
            steps,
            input_tokens,
            output_tokens
        )
    };
}
macro_rules! recovery_fields {
    ($apply:ident) => {
        $apply!(scalar, tool_selection);
        $apply!(scalar, materialization_epoch);
        $apply!(scalar, project);
        $apply!(scalar, next_message);
        $apply!(scalar, next_operation);
        $apply!(scalar, revision);
        $apply!(scalar, stats);
        $apply!(scalar, historian_generation);
        $apply!(list, deleted_sources);
        $apply!(list, knowledge_publications);
        $apply!(list, sources);
        $apply!(list, operations);
        $apply!(list, restored);
        $apply!(list, compartments);
    };
}
macro_rules! materialized_scalars {
    ($apply:ident) => {
        $apply!(
            format_version,
            system,
            epoch,
            model,
            project,
            system_digest,
            tools_digest,
            selection_digest,
            budget,
            source_count,
            source_digest,
            visibility_digest,
            summaries_digest,
            summaries_count,
            compartments_count,
            baseline_summaries_count,
            baseline_compartments_count,
            m0,
            m1,
            last_used_ms,
            folded_tokens,
            reason
        )
    };
}

pub(super) fn write_session(
    writer: &mut Writer<'_>,
    owner: &str,
    session: &Session,
    message_base: Option<usize>,
) -> Result<()> {
    writer.put("session", owner, "context_tokens", &session.context_tokens)?;
    writer.put(
        "session",
        owner,
        "context_revision",
        &session.context_revision,
    )?;
    match message_base {
        Some(base) => {
            writer.append_message_tail(owner, base, &session.messages)?
        }
        None => writer.write_messages(
            owner,
            0..session.messages.len(),
            &session.messages,
        )?,
    }
    writer.list("session.summaries", owner, &session.summaries)?;
    let recovery = &session.recovery;
    macro_rules! field {
        (scalar, $name:ident) => {
            writer.put(
                "recovery",
                owner,
                stringify!($name),
                &recovery.$name,
            )?;
        };
        (list, $name:ident) => {
            writer.list(
                concat!("recovery.", stringify!($name)),
                owner,
                &recovery.$name,
            )?;
        };
    }
    recovery_fields!(field);
    writer.put(
        "recovery",
        owner,
        "materialized",
        &recovery.materialized.is_some(),
    )?;
    if let Some(value) = &recovery.materialized {
        write_materialized(writer, owner, value)?;
    }
    Ok(())
}

pub(super) fn read_session(
    reader: &Reader<'_>,
    owner: &str,
) -> Result<Session> {
    read_session_with_id(reader, owner, reader.value("sessions", "", owner)?)
}

pub(super) fn read_session_with_id(
    reader: &Reader<'_>,
    owner: &str,
    id: Id,
) -> Result<Session> {
    let mut recovery = RecoveryState::default();
    macro_rules! field {
        (scalar, $name:ident) => {
            recovery.$name =
                reader.value("recovery", owner, stringify!($name))?;
        };
        (list, $name:ident) => {
            recovery.$name =
                reader.list(concat!("recovery.", stringify!($name)), owner)?;
        };
    }
    recovery_fields!(field);
    if reader.value::<bool>("recovery", owner, "materialized")? {
        recovery.materialized = Some(read_materialized(reader, owner)?);
    }
    Ok(Session {
        id,
        context_tokens: reader.value("session", owner, "context_tokens")?,
        context_revision: reader.value("session", owner, "context_revision")?,
        messages: reader.list(SESSION_MESSAGES, owner)?,
        summaries: reader.list("session.summaries", owner)?,
        recovery,
    })
}

pub(super) fn write_run(
    writer: &mut Writer<'_>,
    owner: &str,
    run: &Run,
) -> Result<()> {
    macro_rules! fields {
        ($($name:ident),*) => { $(
            writer.put("run",owner,stringify!($name),&run.$name)?;
        )* };
    }
    run_scalars!(fields);
    writer.list("run.tools", owner, &run.tools)?;
    writer.list("run.requests", owner, &run.requests)?;
    Ok(())
}

pub(super) fn read_run(reader: &Reader<'_>, owner: &str) -> Result<Run> {
    macro_rules! fields {
        ($($name:ident),*) => {
            Run {
                $($name: reader.value("run",owner,stringify!($name))?,)*
                tools: reader.list("run.tools",owner)?,
                requests: reader.list("run.requests",owner)?,
            }
        };
    }
    // 目录同时保留 id，迁移时重复记录的身份需要一致。
    let run = run_scalars!(fields);
    let id: u64 = reader.value("runs", "", owner)?;
    if run.id != id {
        return Err(super::super::io("Run membership id mismatch"));
    }
    Ok(run)
}

fn write_materialized(
    writer: &mut Writer<'_>,
    owner: &str,
    value: &ContextMaterialization,
) -> Result<()> {
    macro_rules! fields {
        ($($name:ident),*) => { $(
            writer.put("materialized",owner,stringify!($name),&value.$name)?;
        )* };
    }
    materialized_scalars!(fields);
    writer.list("materialized.entries", owner, &value.entries)?;
    writer.list("materialized.runtime", owner, &value.runtime)?;
    Ok(())
}

fn read_materialized(
    reader: &Reader<'_>,
    owner: &str,
) -> Result<ContextMaterialization> {
    macro_rules! fields {
        ($($name:ident),*) => {
            ContextMaterialization {
                $(
                    $name: reader.value(
                        "materialized",
                        owner,
                        stringify!($name),
                    )?,
                )*
                entries: reader.list("materialized.entries",owner)?,
                runtime: reader.list("materialized.runtime",owner)?,
            }
        };
    }
    Ok(materialized_scalars!(fields))
}
