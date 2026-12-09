//! 可移植类型示例；使用指南见 doc/dev/compat/PORTABLE.org。
//!
//! ```rust
//! use composition_compat::{ComponentValue, PortableValue};
//! use composition_compat::portable::{Callback, ServiceRef};
//! #[derive(ComponentValue, PortableValue)]
//! struct Request<T> { callbacks: Vec<Option<Callback>>, payload: T }
//! #[derive(ComponentValue, PortableValue)]
//! enum Reply<T> { Empty, Data { payload: T } }
//! #[derive(ComponentValue, PortableValue)]
//! struct Chain<T> { value: T, next: Option<Box<Chain<T>>> }
//! fn prove<T: PortableValue>() {}
//! prove::<Request<String>>();
//! prove::<Reply<Vec<Option<u64>>>>();
//! prove::<Chain<String>>();
//! ```
//!
//! ```rust
//! use composition_compat::{Result, component_interface};
//! type Endpoint = composition_compat::portable::Callback;
//! struct Api;
//! #[component_interface(namespace="check", name="alias", version=1, portable)]
//! impl Api {
//!     pub fn relay(&self, callback: Endpoint) -> Result<Endpoint> { Ok(callback) }
//! }
//! ```
//!
//! ```rust
//! use composition_compat::{
//!     ComponentValue, Endpoint, ObjectRef, Result, component_interface,
//! };
//! struct Target;
//! #[component_interface(namespace="check", name="target", version=1)]
//! impl Target { pub fn ready(&self) -> Result<()> { Ok(()) } }
//! #[derive(ComponentValue)]
//! struct LocalDto { callback: Endpoint, service: ObjectRef<Target> }
//! struct LocalApi;
//! #[component_interface(namespace="check", name="local_api", version=1)]
//! impl LocalApi {
//!     pub fn relay(&self, value: LocalDto) -> Result<LocalDto> { Ok(value) }
//! }
//! ```
//!
//! ```compile_fail,E0277
//! use composition_compat::{ComponentValue, PortableValue, Endpoint};
//! #[derive(ComponentValue, PortableValue)]
//! struct Request<T> { value: Vec<Option<T>> }
//! fn prove<T: PortableValue>() {}
//! prove::<Request<Endpoint>>();
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ComponentValue, PortableValue, Endpoint};
//! type Local = Endpoint;
//! #[derive(ComponentValue, PortableValue)]
//! struct Invalid { callbacks: Vec<Option<Local>> }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ComponentValue, PortableValue, Endpoint};
//! type Local = Endpoint;
//! #[derive(ComponentValue, PortableValue)]
//! enum Invalid { Empty, Callback { value: Option<Vec<Local>> } }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{
//!     ComponentValue, PortableValue, ObjectRef, Result, component_interface,
//! };
//! struct LocalApi;
//! #[component_interface(namespace="check", name="local", version=1)]
//! impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
//! type Local = ObjectRef<LocalApi>;
//! #[derive(ComponentValue, PortableValue)]
//! struct Invalid { objects: Vec<Option<Local>> }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{Endpoint, Result, component_interface};
//! type Local = Endpoint;
//! struct Api;
//! #[component_interface(namespace="check", name="alias_arg", version=1, portable)]
//! impl Api {
//!     pub fn accept(&self, value: Local) -> Result<()> { Ok(()) }
//! }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{Endpoint, Result, component_interface};
//! type Local = Endpoint;
//! struct Api;
//! #[component_interface(namespace="check", name="alias_out", version=1, portable)]
//! impl Api {
//!     pub fn produce(&self) -> Result<Local> { unreachable!() }
//! }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ObjectRef, Result, component_interface};
//! struct LocalApi;
//! #[component_interface(namespace="check", name="local", version=1)]
//! impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
//! type Local = ObjectRef<LocalApi>;
//! struct Api;
//! #[component_interface(namespace="test", name="object_arg", version=1, portable)]
//! impl Api {
//!     pub fn accept(&self, value: Vec<Option<Local>>) -> Result<()> { Ok(()) }
//! }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ObjectRef, Result, component_interface};
//! struct LocalApi;
//! #[component_interface(namespace="check", name="local", version=1)]
//! impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
//! type Local = ObjectRef<LocalApi>;
//! struct Api;
//! #[component_interface(namespace="test", name="object_out", version=1, portable)]
//! impl Api {
//!     pub fn produce(&self) -> Result<Option<Vec<Local>>> { Ok(None) }
//! }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ComponentValue, Endpoint, Result, component_interface};
//! #[derive(ComponentValue)]
//! struct Dto { value: Vec<Option<Endpoint>> }
//! struct Api;
//! #[component_interface(namespace="check", name="dto_arg", version=1, portable)]
//! impl Api {
//!     pub fn accept(&self, value: Dto) -> Result<()> { Ok(()) }
//! }
//! ```
//!
//! ```compile_fail
//! use composition_compat::{ComponentValue, Endpoint, Result, component_interface};
//! #[derive(ComponentValue)]
//! struct Dto { value: Option<Vec<Endpoint>> }
//! struct Api;
//! #[component_interface(namespace="check", name="dto_out", version=1, portable)]
//! impl Api {
//!     pub fn produce(&self) -> Result<Dto> { unreachable!() }
//! }
//! ```
//!
//! ```rust
//! use composition_compat::{Component, Result, component_interface};
//! use composition_compat::portable::{CallContext, CallEffect};
//! use std::{cell::Cell, rc::Rc};
//!
//! #[derive(Component)]
//! #[component(portable, input_name = "demo.greeter.inputs")]
//! struct Greeter {
//!     #[input]
//!     prefix: String,
//!     #[state]
//!     live: Rc<Cell<u64>>,
//! }
//!
//! #[component_interface(
//!     namespace = "demo", name = "greeter", version = 1, portable
//! )]
//! impl Greeter {
//!     pub async fn greet(
//!         &self,
//!         context: CallContext,
//!         name: String,
//!     ) -> Result<CallEffect<String>> {
//!         context.sleep(1).await?;
//!         self.live.set(self.live.get() + 1);
//!         let live = self.live.clone();
//!         Ok(CallEffect::new(
//!             format!("{}{name}", self.prefix),
//!             Box::new(move |_| Box::pin(async move {
//!                 live.set(live.get() - 1);
//!                 Ok(())
//!             })),
//!         ))
//!     }
//! }
//! ```
//!
