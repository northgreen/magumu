use crate::{Error, Id, RecoveryError, Result, SourceEntry, SourcePart};

pub(in crate::runner) struct ArchivedMessageSlot(SourceEntry);

impl ArchivedMessageSlot {
    pub(in crate::runner) fn checked(
        source: SourceEntry,
        session: Id,
        project: &str,
        ordinal: usize,
    ) -> Result<Self> {
        if source.ordinal != ordinal
            || source.reference.session != session
            || source.reference.project.id != project
            || source.reference.part != SourcePart::Message
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        Ok(Self(source))
    }

    pub(in crate::runner) fn entry(&self) -> &SourceEntry {
        &self.0
    }
}
