//! Manager与Graph使用同一宿主状态迁移实现，不另建产品专用协议
/// 冻结、导入、完成或中止均使用宿主authority的单一迁移实现
pub(super) type Migration = composition_host::authority::Transition;
