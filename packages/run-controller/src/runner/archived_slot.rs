use crate::{
    Error, Id, Message, RecoveryError, Result, SourceEntry, SourcePart,
};
use magumu_session_api::components::history_access::ReadView;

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

    pub(in crate::runner) fn bind(&self, view: &ReadView) -> Result<()> {
        if self.0.reference.session != view.grant.session
            || self.0.reference.project.id != view.grant.project
            || self.0.reference.session != view.history.scope.session
            || self.0.reference.project.id != view.history.scope.project
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        Ok(())
    }

    pub(in crate::runner) fn check_body(
        &self,
        message: &Message,
    ) -> Result<()> {
        if magumu_context::json_fingerprint(std::slice::from_ref(message))?
            != self.0.reference.digest
        {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        Ok(())
    }
}
