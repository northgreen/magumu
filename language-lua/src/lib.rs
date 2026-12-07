//! 可单独编译和加载的Lua语言支持组件，宿主不链接解释器
//!
//! 此crate只提供稳定C ABI入口，VM、编译工厂与值转换实现在composition_lua::portable。
//! 业务脚本依赖运行时发布的语言契约；替换发现入口不重建已运行的VM
//! 根模块不直接执行脚本；实例通过显式 Kernel 获取调用者记账及代码 owner 目录。
//! VM、回调、工厂与逆操作释放前均须保留原生代码租约，失败清理不得强卸载
composition_native::export_module!(composition_lua::portable::module);
