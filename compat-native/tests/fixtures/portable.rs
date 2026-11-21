use composition_compat::ComponentValue;
use composition_native::{
    native_interface,
    sdk::{Host, Module},
    typed::{Callback, EffectValue, NativeResult, PublishedCallback, PublishedObject},
};
use std::{cell::Cell, rc::Rc};
#[derive(ComponentValue)]
pub struct NeverSeenByHost {
    label: String,
    sequence: u64,
}
struct Portable {
    count: Rc<Cell<u64>>,
}
#[native_interface(namespace = "late", name = "automatic", version = 1)]
impl Portable {
    pub async fn echo(&self, value: NeverSeenByHost) -> NativeResult<NeverSeenByHost> {
        Ok(value)
    }
    pub async fn relay(
        &self,
        host: Host,
        callback: Callback,
        value: NeverSeenByHost,
    ) -> NativeResult<NeverSeenByHost> {
        host.sleep(1).await?;
        let result = callback.call(&host, value).await?;
        callback.release(&host).await?;
        Ok(result)
    }
    pub fn acquire(&self) -> NativeResult<EffectValue<u64>> {
        self.count.set(self.count.get() + 1);
        let count = self.count.clone();
        Ok(EffectValue::new(
            count.get(),
            Box::new(move |_| {
                Box::pin(async move {
                    count.set(count.get() - 1);
                    Ok(composition_native::Wire::Null)
                })
            }),
        ))
    }
    pub fn count(&self) -> NativeResult<u64> {
        Ok(self.count.get())
    }
    pub fn callback(&self, host: Host) -> NativeResult<PublishedCallback> {
        host.publish_typed_callback(|_, text: String| {
            Box::pin(async move { Ok(format!("native-returned:{text}")) })
        })
    }
    pub fn child(&self, host: Host) -> NativeResult<PublishedObject> {
        host.publish(Rc::new(Portable {
            count: Rc::new(Cell::new(0)),
        }))
    }
}
fn module() -> Module {
    Module::from_native(Rc::new(Portable {
        count: Rc::new(Cell::new(0)),
    }))
}
composition_native::export_module!(module);
