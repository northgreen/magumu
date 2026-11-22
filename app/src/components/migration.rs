//! Manager与Graph使用同一宿主状态迁移实现，不另建产品专用协议
pub(super) type Migration = composition_host::authority::Transition;
