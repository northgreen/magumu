//! 可单独编译和加载的Lua语言支持组件，宿主不链接解释器
//!
//! 此crate只提供稳定C ABI入口，VM、编译工厂与值转换实现在composition_lua::portable。
//! 业务脚本依赖运行时发布的语言契约；替换发现入口不重建已运行的VM
composition_native::export_module!(composition_lua::portable::module);
