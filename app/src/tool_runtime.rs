//! app唯一附件存储与受管工具工厂的装配。
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use magumu_orchestration::{Application, AttachmentStore, Error, Result};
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
    let factory = runtime::hosting::factory(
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
    application
        .install::<AttachmentAssembly>(AttachmentAssemblyInputs {
            store: runtime,
            application: application.clone(),
        })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    store.attach(application)?;
    Ok(store)
}
