//! 单次Adapter拥有的纯契约描述；发布时沿用每个对象的真实owner。
use super::*;
use composition_compat::{
    ContractDescriptor, ExportObject, portable::PreparedExport,
};

pub(super) struct PublishedContracts {
    pub model: PreparedExport<k::Model>,
    pub tools: PreparedExport<k::ToolExecutor>,
    pub turns: ContractDescriptor,
    pub facts: PreparedExport<k::Facts>,
    pub events: PreparedExport<k::Events>,
    pub signal: PreparedExport<k::Signal>,
}
impl PublishedContracts {
    pub fn new() -> composition_compat::Result<Self> {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<PublishedContracts>();
        assert_send_sync::<PreparedExport<k::Model>>();
        assert_send_sync::<PreparedExport<k::ToolExecutor>>();
        assert_send_sync::<PreparedExport<k::Facts>>();
        assert_send_sync::<PreparedExport<k::Events>>();
        assert_send_sync::<PreparedExport<k::Signal>>();
        assert_send_sync::<ContractDescriptor>();
        Ok(Self {
            model: PreparedExport::new()?,
            tools: PreparedExport::new()?,
            turns: ContractDescriptor::new(k::TurnSource::contract())?,
            facts: PreparedExport::new()?,
            events: PreparedExport::new()?,
            signal: PreparedExport::new()?,
        })
    }
}

#[cfg(test)]
#[path = "contracts_tests.rs"]
mod tests;
