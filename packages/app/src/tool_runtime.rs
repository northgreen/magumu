//! app唯一附件存储与受管工具工厂的装配。
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_run_controller::{Application, AttachmentStore, Error, Result};
use magumu_tools_provider::{hosting::Factory, runtime};
use std::rc::Rc;

#[derive(composition_host::Component)]
#[component(
    contracts = attachment_contracts(),
    exports = export_attachments,
)]
struct AttachmentAssembly {
    #[input]
    store: runtime::AttachmentStore,
    #[input]
    application: Application,
}
fn attachment_contracts() -> Vec<composition_compat::Contract> {
    vec![
        magumu_agent::AttachmentReader::contract(),
        magumu_tools_provider::attachments::TrustedImport::contract(),
        magumu_tools_provider::attachments::Collector::contract(),
        Factory::contract(),
    ]
}
fn export_attachments(
    instance: Rc<AttachmentAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let factory = runtime::hosting::managed_factory(
        instance.application.clone(),
        instance.store.clone(),
    )
    .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    Ok(vec![
        Rc::new(instance.store.reader()).export(&executor, owner.clone())?,
        Rc::new(instance.store.importer()).export(&executor, owner.clone())?,
        Rc::new(instance.store.collector()).export(&executor, owner.clone())?,
        Rc::new(factory).export(&executor, owner)?,
    ])
}

/// 在原应用中装配唯一附件 owner，共享导入、读取、回收与工具工厂的存储。
/// 任一附件合同已存在时返回 Configuration，避免并列存储分裂引用与回收。
/// 安装成功后将业务客户端绑定至同一 Application 并返回供各领域复用。
pub async fn install_attachments(
    application: &Application,
    store: AttachmentStore,
) -> Result<AttachmentStore> {
    let installed = attachment_contracts().iter().any(|contract| {
        application
            .interfaces()
            .describe(&contract.interface.key())
            .is_ok()
    });
    if installed {
        return Err(Error::Configuration(
            "附件能力已装配；宿主必须复用唯一存储".into(),
        ));
    }
    let runtime = runtime::AttachmentStore::new(store.root().to_owned());
    let listing =
        runtime::hosting::prepare_directory_listing().map_err(protocol)?;
    let listing = application
        .install_prepared(listing)
        .await
        .map_err(protocol)?;
    let attachments = match application
        .install::<AttachmentAssembly>(AttachmentAssemblyInputs {
            store: runtime,
            application: application.clone(),
        })
        .await
    {
        Ok(attachments) => attachments,
        Err(error) => {
            listing.retire().await.map_err(protocol)?;
            return Err(protocol(error));
        }
    };
    if let Err(error) = store.attach(application) {
        let attachments_cleanup = attachments.retire().await;
        let listing_cleanup = listing.retire().await;
        attachments_cleanup.and(listing_cleanup).map_err(protocol)?;
        return Err(error);
    }
    Ok(store)
}

fn protocol(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
