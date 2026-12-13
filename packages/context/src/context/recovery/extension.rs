//! 跨包恢复行为；运行宿主通过此 trait 使用来源与回收算法。
use super::*;
/// 会话来源、保护和分层历史的算法接口。
pub trait RecoveryStateExt {
    /// 恢复算法：synchronize。
    fn synchronize(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()>;
    /// 内部算法：append_sources。
    fn append_sources(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()>;
    /// 内部算法：call_owner。
    fn call_owner(
        &self,
        messages: &[Message],
        ordinal: usize,
    ) -> RecoveryResult<Option<SourceCall>>;
    /// 恢复算法：locate。
    fn locate(
        &self,
        source: &SourceRef,
        messages: &[Message],
    ) -> RecoveryResult<usize>;
    /// 恢复算法：expand。
    fn expand(
        &self,
        messages: &[Message],
        source: &SourceRef,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourcePage>;
    /// 恢复算法：search。
    fn search(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
    ) -> Vec<HistoryHit>;
    /// 恢复算法：search_filtered。
    fn search_filtered(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
        eligible: impl Fn(usize, &Message) -> bool,
    ) -> Vec<HistoryHit>;
    /// 恢复算法：expand_range。
    fn expand_range(
        &self,
        messages: &[Message],
        source: &SourceRef,
        count: usize,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourceRangePage>;
    /// 恢复算法：publish_layers。
    fn publish_layers(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        layers: Vec<Compartment>,
    ) -> RecoveryResult<()>;
    /// 恢复算法：publish_compartment。
    fn publish_compartment(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        candidate: Compartment,
    ) -> RecoveryResult<()>;
    /// 恢复算法：reset_projection。
    fn reset_projection(&mut self);
    /// 恢复算法：reduce。
    fn reduce(
        &mut self,
        messages: &[Message],
        source: SourceRef,
        revision: u64,
    ) -> RecoveryResult<u64>;
    /// 恢复算法：rebuild。
    fn rebuild(
        &mut self,
        messages: &[Message],
        durable_messages: usize,
        protection: &ProjectionProtection,
        permitted: bool,
        reason: &str,
    );
    /// 恢复算法：hidden。
    fn hidden(&self, message: u64) -> bool;
    /// 恢复算法：hidden_messages。
    fn hidden_messages(&self) -> std::collections::BTreeSet<u64>;
    /// 恢复算法：visible_message_ids。
    fn visible_message_ids(&self) -> std::collections::BTreeSet<u64>;
    /// 恢复算法：restore。
    fn restore(
        &mut self,
        source: &SourceRef,
        messages: &[Message],
    ) -> RecoveryResult<()>;
    /// 恢复算法：project_message。
    fn project_message(
        &self,
        index: usize,
        message: &Message,
        expose_source: bool,
        hidden: &std::collections::BTreeSet<u64>,
    ) -> Message;
    /// 内部算法：protected_messages。
    fn protected_messages(
        &self,
        messages: &[Message],
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize>;
    /// 内部算法：tool_groups。
    fn tool_groups(&self, messages: &[Message]) -> BTreeMap<u64, Vec<usize>>;
    /// 内部算法：retained_tools。
    fn retained_tools(
        &self,
        messages: &[Message],
        groups: &BTreeMap<u64, Vec<usize>>,
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize>;
}
impl RecoveryStateExt for RecoveryState {
    fn synchronize(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()> {
        archive::append_sources(self, session, messages)
    }
    fn append_sources(
        &mut self,
        session: Id,
        messages: &[Message],
    ) -> RecoveryResult<()> {
        archive::append_sources(self, session, messages)
    }
    fn call_owner(
        &self,
        messages: &[Message],
        ordinal: usize,
    ) -> RecoveryResult<Option<SourceCall>> {
        archive::call_owner(self, messages, ordinal)
    }
    fn locate(
        &self,
        source: &SourceRef,
        messages: &[Message],
    ) -> RecoveryResult<usize> {
        archive::locate(self, source, messages)
    }
    fn expand(
        &self,
        messages: &[Message],
        source: &SourceRef,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourcePage> {
        archive::expand(self, messages, source, offset, limit)
    }
    fn search(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
    ) -> Vec<HistoryHit> {
        archive::search(self, messages, query, limit)
    }
    fn search_filtered(
        &self,
        messages: &[Message],
        query: &str,
        limit: usize,
        eligible: impl Fn(usize, &Message) -> bool,
    ) -> Vec<HistoryHit> {
        archive::search_filtered(self, messages, query, limit, eligible)
    }
    fn expand_range(
        &self,
        messages: &[Message],
        source: &SourceRef,
        count: usize,
        offset: usize,
        limit: usize,
    ) -> RecoveryResult<SourceRangePage> {
        archive::expand_range(self, messages, source, count, offset, limit)
    }
    fn publish_layers(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        layers: Vec<Compartment>,
    ) -> RecoveryResult<()> {
        historian::publish_layers(self, messages, revision, generation, layers)
    }
    fn publish_compartment(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        candidate: Compartment,
    ) -> RecoveryResult<()> {
        historian::publish_compartment(
            self, messages, revision, generation, candidate,
        )
    }
    fn reset_projection(&mut self) {
        projection::reset_projection(self)
    }
    fn reduce(
        &mut self,
        messages: &[Message],
        source: SourceRef,
        revision: u64,
    ) -> RecoveryResult<u64> {
        projection::reduce(self, messages, source, revision)
    }
    fn rebuild(
        &mut self,
        messages: &[Message],
        durable_messages: usize,
        protection: &ProjectionProtection,
        permitted: bool,
        reason: &str,
    ) {
        projection::rebuild(
            self,
            messages,
            durable_messages,
            protection,
            permitted,
            reason,
        )
    }
    fn hidden(&self, message: u64) -> bool {
        projection::hidden(self, message)
    }
    fn hidden_messages(&self) -> std::collections::BTreeSet<u64> {
        projection::hidden_messages(self)
    }
    fn visible_message_ids(&self) -> std::collections::BTreeSet<u64> {
        projection::visible_message_ids(self)
    }
    fn restore(
        &mut self,
        source: &SourceRef,
        messages: &[Message],
    ) -> RecoveryResult<()> {
        projection::restore(self, source, messages)
    }
    fn project_message(
        &self,
        index: usize,
        message: &Message,
        expose_source: bool,
        hidden: &std::collections::BTreeSet<u64>,
    ) -> Message {
        projection::project_message(self, index, message, expose_source, hidden)
    }
    fn protected_messages(
        &self,
        messages: &[Message],
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize> {
        protection::protected_messages(self, messages, policy)
    }
    fn tool_groups(&self, messages: &[Message]) -> BTreeMap<u64, Vec<usize>> {
        protection::tool_groups(self, messages)
    }
    fn retained_tools(
        &self,
        messages: &[Message],
        groups: &BTreeMap<u64, Vec<usize>>,
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize> {
        protection::retained_tools(self, messages, groups, policy)
    }
}
