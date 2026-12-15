//! 测试显式装配工具提供者；附件根由调用方的临时目录拥有。
#![allow(dead_code)]
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Object};
use composition_host::Application;
use magumu_tools_provider::capabilities::{Executor, ExecutorClient};
use magumu_tools_provider::{hosting::Factory, runtime::AttachmentStore};
use std::{cell::Cell, path::Path, rc::Rc};
use tokio::sync::Notify;

struct Gate {
    entered: Rc<Notify>,
    release: Rc<Notify>,
    used: Cell<bool>,
    observe_cancellation: bool,
}

impl Gate {
    async fn wait(
        &self,
        ctx: &CallContext,
        control: &magumu_agent::Control,
    ) -> composition_compat::Result<()> {
        if !self.observe_cancellation {
            // This gate holds only the accepted result, even during retirement.
            self.entered.notify_one();
            self.release.notified().await;
            return Ok(());
        }
        let subscription = control.subscribe(ctx).await?;
        let waiting = subscription.wait();
        tokio::pin!(waiting);
        self.entered.notify_one();
        tokio::select! {
            result = &mut waiting => {
                result?;
                subscription.release().await?;
            }
            _ = self.release.notified() => {
                subscription.release().await?;
                waiting.await?;
            }
        }
        Ok(())
    }
}

fn gated_factory(mut factory: Factory, gate: Rc<Gate>) -> Factory {
    let builtin = factory.builtin.clone();
    factory.builtin = Rc::new(move |ctx, input| {
        let operation = builtin(ctx.clone(), input);
        let gate = gate.clone();
        Box::pin(async move {
            let mut result = operation.await?;
            let Ok(binding) = &mut result else {
                return Ok(result);
            };
            if binding.spec.name != "fs.list" {
                return Ok(result);
            }
            let original = binding.executor.clone();
            let executor =
                Executor(Rc::new(move |ctx, (call, capabilities)| {
                    let original = original.clone();
                    let gate = gate.clone();
                    Box::pin(async move {
                        let control = capabilities.control.clone();
                        let client = ExecutorClient::new(
                            original.object.clone(),
                            ctx.clone(),
                        )?;
                        let result = client.execute(call, capabilities).await;
                        if !gate.used.replace(true) {
                            gate.wait(&ctx, &control).await?;
                        }
                        result
                    })
                }));
            binding.executor =
                ServiceRef::new(ctx.publish(Rc::new(executor))?)?;
            Ok(result)
        })
    });
    factory
}

#[derive(composition_host::Component)]
#[component(contracts = contracts(), exports = export)]
struct Provider {
    #[input]
    application: Application,
    #[input]
    store: AttachmentStore,
    #[input]
    gate: Option<Rc<Gate>>,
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
    let factory = match &provider.gate {
        Some(gate) => gated_factory(factory, gate.clone()),
        None => factory,
    };
    Ok(vec![
        Rc::new(factory).export(&executor, owner.clone())?,
        Rc::new(provider.store.reader()).export(&executor, owner.clone())?,
        Rc::new(provider.store.importer()).export(&executor, owner.clone())?,
        Rc::new(provider.store.collector()).export(&executor, owner)?,
    ])
}
/// 安装唯一运行期存储，并返回绑定同一应用和根路径的业务客户端。
pub async fn install(
    application: &Application,
    root: &Path,
) -> magumu_session_api::AttachmentStore {
    install_provider(application, root, None).await
}

/// 在首个 fs.list 的真实结果返回前等待调用方释放。
pub async fn install_with_gate(
    application: &Application,
    root: &Path,
    entered: Rc<Notify>,
    release: Rc<Notify>,
) -> magumu_session_api::AttachmentStore {
    let gate = Rc::new(Gate {
        entered,
        release,
        used: Cell::new(false),
        observe_cancellation: true,
    });
    install_provider(application, root, Some(gate)).await
}

/// Hold an accepted result without a second managed cancellation call.
pub async fn install_with_result_gate(
    application: &Application,
    root: &Path,
    entered: Rc<Notify>,
    release: Rc<Notify>,
) -> magumu_session_api::AttachmentStore {
    let gate = Rc::new(Gate {
        entered,
        release,
        used: Cell::new(false),
        observe_cancellation: false,
    });
    install_provider(application, root, Some(gate)).await
}

async fn install_provider(
    application: &Application,
    root: &Path,
    gate: Option<Rc<Gate>>,
) -> magumu_session_api::AttachmentStore {
    let root = root.join("attachments");
    let client = magumu_session_api::AttachmentStore::new(root.clone());
    client.attach(application).unwrap();
    application
        .install::<Provider>(ProviderInputs {
            application: application.clone(),
            store: AttachmentStore::new(root),
            gate,
        })
        .await
        .unwrap();
    client
}
pub async fn temporary(application: &Application) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    install(application, root.path()).await;
    root
}
