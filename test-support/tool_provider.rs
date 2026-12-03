//! 测试显式装配工具提供者；附件根由调用方的临时目录拥有。
#![allow(dead_code)]
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use composition_host::Application;
use magumu_tools_provider::{hosting::Factory, runtime::AttachmentStore};
use std::{path::Path, rc::Rc};

#[derive(composition_host::Component)]
#[component(contracts = contracts(), exports = export)]
struct Provider {
    #[input]
    application: Application,
    #[input]
    store: AttachmentStore,
}
fn contracts() -> Vec<composition_compat::Contract> {
    vec![
        Factory::contract(),
        magumu_agent::AttachmentReader::contract(),
        magumu_tools_provider::attachments::TrustedImport::contract(),
        magumu_tools_provider::attachments::Collector::contract(),
    ]
}
fn export(
    provider: Rc<Provider>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let factory = magumu_tools_provider::runtime::hosting::factory(
        provider.application.clone(),
        provider.store.clone(),
    )
    .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    Ok(vec![
        Rc::new(factory).export(&executor, owner.clone())?,
        Rc::new(provider.store.reader()).export(&executor, owner.clone())?,
        Rc::new(provider.store.importer()).export(&executor, owner.clone())?,
        Rc::new(provider.store.collector()).export(&executor, owner)?,
    ])
}
pub async fn install(application: &Application, root: &Path) {
    application
        .install::<Provider>(ProviderInputs {
            application: application.clone(),
            store: AttachmentStore::new(root.join("attachments")),
        })
        .await
        .unwrap();
}
pub async fn temporary(application: &Application) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    install(application, root.path()).await;
    root
}
