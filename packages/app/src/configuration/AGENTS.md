# 应用配置装配

- `catalog.rs` 组合所有者发布的 Draft-07 声明；业务声明来源是 agent::declarations、magumu_tui::configuration、magumu_knowledge::configuration。keymap/startup是独立文件/CLI投影，应用与keymap根均无版本字段。内置Adapter通过统一registry挂载，按名称选择专属Schema，同名多major报歧义
- 不可变builtin目录只构造一份，返回独立候选副本；动态组件声明、模型候选
  enum/examples及合成Schema继续各自完整校验。编译结果只在原CompilationScope
  的有界完整指纹缓存中复用，外部声明的代码hash/backend修订仍重新发现。
- `discovery.rs` 只读代码与 `<代码完整路径>.config.json`，校验 backend/interface/SHA-256；不运行 initialize、Backend、模型或维护任务。原生加载是可信代码边界，不声称恶意进程下的文件系统沙箱
- 清单只增加 `settings` 这个明确扩展点，先按匹配代码的组件声明校验，再剥离给启动便利 DTO。不得把 deny_unknown_fields 改成忽略未知字段。Backend 非空 options 必须有其发布的 backend_options_schema，按 language/major 绑定
- `registration.rs` 持有受限 control，内置通过三个类型化 ConfigRef 读取；每个动态候选只获自己的 Binder，独立注册代次 Scope 随 Prepared 保留，失败/退役自动清理。目录候选可见性的严格原子提交需要 host 事务入口，目前不得宣称目录与 cutover 已原子发布
- 完整包按声明身份嵌套 definitions，通过 Schemars RecursiveTransform 搬移本地引用，不改 keywords、不改 examples/default 里的业务数据。导出只使用声明，不填入实例值
- `launch.rs` 复用真实 CLI 的日志级别、互斥检查；startup 检查入口不代表应用会自动载入启动 JSON。Keymap 由 TUI DTO 派生，具名语义检查仍由 Bindings 编译器承担
- 生效只沿现有组件重载入口；其余 restart。不得为日志、调度、Provider、知识维护伪造 live 更新

验证：`cargo test -p magumu --test component_configuration --test configuration_cli --test config_sources`，`cargo test -p magumu --bin magumu components::`，以及 `node packages/app/tests/component_configuration_jsonls.mjs`。JSONLS 测试复用 packages/config/editor-tests 的锁定开发依赖，所有生成文件仅在临时目录
