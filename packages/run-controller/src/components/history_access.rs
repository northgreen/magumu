//! 实时核验委托原 Actor，I/O 由历史存储组件独立处理。
use crate::coordinator::ActorClient;
use crate::{Application, Error, Result};
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_session_api::components::history_access::{Backend, Service};
use magumu_session_api::components::history_access::{presentation, tool};
use magumu_session_api::history::HistoryPresentation;
use magumu_session_api::history_access::{
    HistoryReadCheck, HistoryReadGrant, HistoryToolLookup,
    HistoryToolPresentation, HistoryToolPresentations, HistoryToolRecord,
};
use magumu_session_api::{LocalFuture, SourceEntry};
use std::rc::Rc;

struct Access {
    client: ActorClient,
}
impl Backend for Access {
    fn check_range(
        &self,
        grant: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> LocalFuture<Result<Vec<SourceEntry>>> {
        let client = self.client.clone();
        Box::pin(async move {
            client.raw_history_read_range(grant, start, count).await
        })
    }

    fn check(
        &self,
        request: HistoryReadCheck,
    ) -> LocalFuture<Result<HistoryReadGrant>> {
        let client = self.client.clone();
        Box::pin(async move { client.raw_history_read(request).await })
    }
}

impl presentation::Backend for Access {
    fn presentations(
        &self,
        grant: HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> LocalFuture<Result<Vec<HistoryPresentation>>> {
        let client = self.client.clone();
        Box::pin(async move {
            client.raw_history_presentations(grant, sources).await
        })
    }
}

impl tool::Backend for Access {
    fn presentations(
        &self,
        request: HistoryToolPresentations,
    ) -> LocalFuture<Result<Vec<Option<HistoryToolPresentation>>>> {
        let client = self.client.clone();
        Box::pin(
            async move { client.raw_history_tool_presentations(request).await },
        )
    }

    fn lookup(
        &self,
        request: HistoryToolLookup,
    ) -> LocalFuture<Result<Option<HistoryToolRecord>>> {
        let client = self.client.clone();
        Box::pin(async move { client.raw_history_tool(request).await })
    }
}

#[derive(composition_host::Component)]
#[component(
    contracts = vec![
        Service::contract(),
        presentation::Service::contract(),
        tool::Service::contract(),
    ],
    exports = export
)]
struct HistoryAccess {
    /// 读取服务先排空，随后才允许原运行权威关闭。
    #[inject]
    _coordinator: magumu_session_api::control::CoordinatorServiceClient,
    /// 原运行单写者，仅保留身份转交能力。
    #[input]
    client: ActorClient,
}

fn export(
    instance: Rc<HistoryAccess>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let backend = Rc::new(Access {
        client: instance.client.clone(),
    });
    let access = Rc::new(Service::new(backend.clone()));
    let presentation = Rc::new(presentation::Service::new(backend.clone()));
    let tool = Rc::new(tool::Service::new(backend));
    Ok(vec![
        access.export_owned(
            &executor,
            owner.core_owner(),
            Service::contract().interface,
        )?,
        presentation.export_owned(
            &executor,
            owner.core_owner(),
            presentation::Service::contract().interface,
        )?,
        tool.export_owned(
            &executor,
            owner.core_owner(),
            tool::Service::contract().interface,
        )?,
    ])
}

pub(crate) async fn install(
    application: &Application,
    client: ActorClient,
) -> Result<()> {
    application
        .install::<HistoryAccess>(HistoryAccessInputs { client })
        .await
        .map_err(|error| {
            Error::Protocol(format!("历史来源核验装配失败：{error}",))
        })?;
    Ok(())
}
