use composition_native::{
    native_interface,
    sdk::{Host, Module},
    typed::{Callback, NativeResult},
};
use std::{rc::Rc, thread::ThreadId, time::Duration};

struct Isolated {
    creator: ThreadId,
}
#[native_interface(namespace = "late", name = "isolated", version = 1)]
impl Isolated {
    pub fn same_thread(&self) -> NativeResult<bool> {
        Ok(self.creator == std::thread::current().id())
    }
    pub fn block(&self, milliseconds: u64) -> NativeResult<bool> {
        assert_eq!(self.creator, std::thread::current().id());
        std::thread::sleep(Duration::from_millis(milliseconds));
        Ok(true)
    }
    pub async fn callback(&self, host: Host, callback: Callback) -> NativeResult<bool> {
        assert_eq!(self.creator, std::thread::current().id());
        let result = callback.call(&host, true).await?;
        assert_eq!(self.creator, std::thread::current().id());
        Ok(result)
    }
}
impl Drop for Isolated {
    fn drop(&mut self) {
        assert_eq!(self.creator, std::thread::current().id());
    }
}
fn module() -> Module {
    Module::from_native(Rc::new(Isolated {
        creator: std::thread::current().id(),
    }))
}
composition_native::export_module!(module);
