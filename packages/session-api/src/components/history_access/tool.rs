//! Source-bound retrieval of one historical tool execution.

use super::{Client, ReadView, bridge};
use crate::history_access::{
    HistoryReadCheck, HistoryToolLookup, HistoryToolPresentation,
    HistoryToolPresentations, HistoryToolRecord, MAX_TOOL_PRESENTATION_SOURCES,
};
use crate::{
    Error, LocalFuture, RecoveryError, Result, SourceEntry, ToolExecution,
};
use composition_compat::component_interface;
use std::rc::Rc;

/// Managed historical execution lookup, with its own interface identity.
pub const INTERFACE: &str = "agent.history_tool_lookup/v1";

/// Live authority for exact historical execution records.
pub trait Backend: super::Backend {
    /// Authenticate loaded sources and resolve their original call owners.
    fn presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> LocalFuture<Result<Vec<Option<HistoryToolPresentation>>>>;

    /// Check live access to the result and call owner before reading the record.
    fn lookup(
        &self,
        request: HistoryToolLookup,
    ) -> LocalFuture<Result<Option<HistoryToolRecord>>>;
}

/// Managed endpoint for the trusted history lookup client.
pub struct Service(Rc<dyn Backend>);

impl Service {
    /// Bind the source and execution authority.
    pub fn new(backend: Rc<dyn Backend>) -> Self {
        Self(backend)
    }
}

#[component_interface(
    namespace = "agent",
    name = "history_tool_lookup",
    version = 1
)]
impl Service {
    /// Read bounded tool headers without retrieving execution records.
    pub async fn presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> composition_compat::Result<Result<Vec<Option<HistoryToolPresentation>>>>
    {
        Ok(self.authorized_presentations(request).await)
    }

    /// Look up one result by its exact source, including its call anchor.
    pub async fn lookup(
        &self,
        request: HistoryToolLookup,
    ) -> composition_compat::Result<Result<Option<ToolExecution>>> {
        Ok(self.authorized_lookup(request).await)
    }
}

impl Service {
    async fn authorized_presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> Result<Vec<Option<HistoryToolPresentation>>> {
        if request.sources.len() > MAX_TOOL_PRESENTATION_SOURCES {
            return Err(Error::InvalidArguments(
                "too many tool presentation sources".into(),
            ));
        }
        let result = self.0.presentations(request.clone()).await?;
        if result.len() != request.sources.len() {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        let mut sources = request.sources;
        sources.extend(result.iter().flatten().map(|item| item.owner.clone()));
        self.0
            .check(HistoryReadCheck {
                agent: request.grant.agent,
                expected: Some(request.grant),
                sources,
            })
            .await?;
        Ok(result)
    }

    async fn authorized_lookup(
        &self,
        request: HistoryToolLookup,
    ) -> Result<Option<ToolExecution>> {
        let record = self.0.lookup(request.clone()).await?;
        let mut sources = vec![request.result];
        let execution = record.map(|record| {
            sources.push(record.owner);
            record.execution
        });
        self.0
            .check(HistoryReadCheck {
                agent: request.grant.agent,
                expected: Some(request.grant),
                sources,
            })
            .await?;
        Ok(execution)
    }
}

impl Client {
    /// Resolve bounded presentation for the exact loaded entries in this view.
    pub async fn tool_presentations(
        &self,
        view: &ReadView,
        sources: Vec<SourceEntry>,
    ) -> Result<Vec<Option<HistoryToolPresentation>>> {
        if !view.matches_grant() {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        let request = HistoryToolPresentations {
            grant: view.grant.clone(),
            sources,
        };
        let scope = self
            .application
            .scope(
                "history.authorized.tool_presentations",
                vec![INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            ServiceClient::new(object, context)?
                .presentations(request)
                .await
        }
        .await
        .map_err(bridge);
        let cleanup = scope.close().await.map_err(bridge);
        let value = result??;
        cleanup?;
        Ok(value)
    }

    /// Return the original execution after rechecking both sources live.
    pub async fn tool_execution(
        &self,
        view: &ReadView,
        result: SourceEntry,
    ) -> Result<Option<ToolExecution>> {
        if !view.matches_grant() {
            return Err(Error::Recovery(RecoveryError::SourceChanged));
        }
        self.lookup_tool(HistoryToolLookup {
            grant: view.grant.clone(),
            result,
        })
        .await
    }

    async fn lookup_tool(
        &self,
        request: HistoryToolLookup,
    ) -> Result<Option<ToolExecution>> {
        let scope = self
            .application
            .scope("history.authorized.tool", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            ServiceClient::new(object, context)?.lookup(request).await
        }
        .await
        .map_err(bridge);
        let cleanup = scope.close().await.map_err(bridge);
        let value = result??;
        cleanup?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history_access::HistoryReadGrant;
    use crate::{ProjectIdentity, SourceCall, SourcePart, SourceRef};
    use std::cell::Cell;

    struct RevokeAfterLookup {
        owner: SourceEntry,
        result: SourceEntry,
        grant: HistoryReadGrant,
        looked_up: Cell<bool>,
    }

    impl super::super::Backend for RevokeAfterLookup {
        fn check_range(
            &self,
            _: HistoryReadGrant,
            _: usize,
            _: usize,
        ) -> LocalFuture<Result<Vec<SourceEntry>>> {
            unreachable!("tool lookup checks exact sources")
        }

        fn check(
            &self,
            request: HistoryReadCheck,
        ) -> LocalFuture<Result<HistoryReadGrant>> {
            assert!(self.looked_up.get());
            assert_eq!(request.agent, self.grant.agent);
            assert_eq!(request.expected.as_ref(), Some(&self.grant));
            assert_eq!(
                request.sources,
                [self.result.clone(), self.owner.clone()]
            );
            Box::pin(async { Err(Error::PermissionDenied("revoked".into())) })
        }
    }

    impl Backend for RevokeAfterLookup {
        fn presentations(
            &self,
            request: HistoryToolPresentations,
        ) -> LocalFuture<Result<Vec<Option<HistoryToolPresentation>>>> {
            assert_eq!(request.grant, self.grant);
            assert_eq!(
                request.sources.as_slice(),
                std::slice::from_ref(&self.result),
            );
            self.looked_up.set(true);
            let owner = self.owner.clone();
            Box::pin(async move {
                Ok(vec![Some(HistoryToolPresentation {
                    owner,
                    run: 5,
                    name: "tool".into(),
                    arguments: None,
                })])
            })
        }

        fn lookup(
            &self,
            request: HistoryToolLookup,
        ) -> LocalFuture<Result<Option<HistoryToolRecord>>> {
            assert_eq!(request.grant, self.grant);
            assert_eq!(request.result, self.result);
            self.looked_up.set(true);
            let record = HistoryToolRecord {
                owner: self.owner.clone(),
                execution: ToolExecution {
                    tool_session: Some("owner".into()),
                    tool_generation: 11,
                    approval: None,
                    id: "tool-call".into(),
                    run: 5,
                    agent: 1,
                    name: "tool".into(),
                    arguments: serde_json::json!({"a": 1}),
                    state: "completed".into(),
                    output: Some(serde_json::json!(42)),
                    error: None,
                    progress: String::new(),
                    started_ms: 0,
                    finished_ms: Some(1),
                },
            };
            Box::pin(async { Ok(Some(record)) })
        }
    }

    #[tokio::test]
    async fn endpoint_withholds_record_when_either_source_is_revoked() {
        let grant = HistoryReadGrant {
            agent: 1,
            session: 2,
            project: "project".into(),
            context_revision: 3,
            policy_revision: 4,
        };
        let owner = SourceEntry {
            reference: SourceRef {
                project: ProjectIdentity {
                    id: grant.project.clone(),
                },
                session: grant.session,
                message: 1,
                part: SourcePart::Message,
                call: None,
                digest: 123,
            },
            ordinal: 0,
        };
        let mut result = owner.clone();
        result.ordinal = 1;
        result.reference.message = 2;
        result.reference.digest = 456;
        result.reference.call = Some(SourceCall {
            owner: 1,
            slot: 0,
            provider_id: "tool-call".into(),
        });
        let backend = Rc::new(RevokeAfterLookup {
            owner,
            result: result.clone(),
            grant: grant.clone(),
            looked_up: Cell::new(false),
        });
        let service = Service::new(backend.clone());
        assert!(matches!(
            service
                .presentations(HistoryToolPresentations {
                    grant: grant.clone(),
                    sources: vec![result.clone()],
                })
                .await,
            Ok(Err(Error::PermissionDenied(_)))
        ));
        backend.looked_up.set(false);
        assert!(matches!(
            service.lookup(HistoryToolLookup { grant, result }).await,
            Ok(Err(Error::PermissionDenied(_)))
        ));
    }
}
