//! 工具领域合同与受管运行实现；默认只暴露数据和能力声明。

#[cfg(test)]
extern crate self as magumu_tools_provider;

pub mod attachments;
pub mod capabilities;
pub mod error;
pub mod lsp;
pub mod lua;
pub mod object;
pub mod permission;
pub mod resources;
pub mod spec;
pub mod vcs;
pub mod workspace;

#[cfg(feature = "runtime")]
pub mod runtime;

pub use error::{Error, Result};
pub use magumu_agent::content::{ContentBlock, ImageRef, ToolOutput};
pub use spec::{Permission, ToolCategory, ToolSpec};
pub use workspace::FileFailure;

#[cfg(feature = "runtime")]
pub use runtime::{Directory, Registration, Tool, ToolContext};
pub mod builtin;
pub mod hosting;
