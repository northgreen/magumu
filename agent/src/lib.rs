//! 最小受管执行内核：准备、事实屏障、生成、工具批次及真实排空。
//! 所有提供者调用均通过宏生成的 core 受管能力完成。

mod batch;
pub mod content;
mod engine;
pub mod execution;
pub mod facts;
mod feedback;
pub mod interfaces;
mod managed_failure;
pub mod memory;
pub mod model;
mod observation;
mod payload_budget;

pub use engine::Loop;
pub use engine::LoopClient;
pub use execution::*;
pub use interfaces::*;
pub use memory::MemorySession;
