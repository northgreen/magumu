# 跨语言自动导出宏

过程宏包 composition_compat_macros，只依赖 syn/quote，不依赖语言解释器或运行时；由 composition_compat 重新导出

`ComponentValue` 为结构体、元组结构体、枚举和具体泛型实例生成语言无关类型描述与值转换。名义类型名称来自完整Rust类型名，递归描述先占位再递归填充，字段集合和分支转换严格校验。不得通过serde_json转换业务Value，否则会丢失对象、函数句柄或整数精度

`component_interface(namespace,name,version)` 为具体固有impl中的公开&self方法生成Contract、分派和同名Client。异步方法等待时不持有RefCell借用。方法返回Result<T>或Result<TypedEffect<T>>；后者erase时即使输出转换失败也保留undo。生成代码只使用composition_compat的公开API，不生成目标语言特定绑定

不支持的union、泛型方法、可变/消费self等应产生编译错误，不能默默跳过可见方法。私有方法不进入公开契约。类型化Client构造时比较完整契约指纹

宏运行行为测试见compat/tests/macros.rs，真实Lua对象互操作测试见compat-lua/tests/lifecycle.rs。这里不提供动态库ABI；自动分派生成不能当作动态加载已实现的证据
