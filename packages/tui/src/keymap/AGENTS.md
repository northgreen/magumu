# Keymap编译器与规则目录

- `config.rs`：严格无版本用户定义、有限目标/参数、规范化校验与覆盖。键序列使用数组；完整绑定与前缀的计时歧义在编译时拒绝。合并后再验证，发布必须原子
- `matcher.rs`：纯Trie匹配、Mode继承、前缀/Hydra状态迁移与解释；可变InputState只属于Desktop。安全入口仍使用同一配置，不硬编码Ctrl+d。输入generation防止旧异步结果退出新Hydra
- `registry.rs`：KeymapService定义权威，保存用户与注册者贡献，编译快照与generation；Desktop只缓存编译结果和视图状态。动态shortcut转换为command:动作，不建立物理按键旁路
- `defaults.rs`：默认绑定与Mode/Hydra数据，不承载业务执行。Action身份由动作提供者声明，禁止ActionRegistry反向依赖此文件来发现动作
- `mod.rs`：唯一KeyStroke解析/命名边界，检查F1–F24、方向/编辑键和修饰键；终端无法区分的事件不能承诺不同语义

Buffer共享定义，Window保存每个Buffer视图的活动模式；切焦点、模态、目录换代时重校验前缀与Hydra。每键只查本地快照；不得为匹配或普通文本编辑新增目录RPC、Scope或完整Editor序列化

palette与keymap/buffers搜索模式均独立消费文本，不继承browse的i/v/j等普通字母
快捷键；筛选显示与提交目标共用本地化说明投影，原命令身份及generation保持不变

用户指南见doc/dev/tui/KEYMAP.org；纯匹配测试keymap.rs，实际组件测试component_keymap.rs/action_lifecycle.rs，PTY见packages/app/tests/pty_keymap.py。默认保留Alt+↑↓切agent，Ctrl+p/n为编辑历史；ui.editor/v2只在外部策略边界传规范语义事件。Config/Mode/Hydra/Binding等直接映射稳定名义协议，wire.rs处理受限动态args，sizing.rs按外部无版本JSON编码计数。Binding.version仍是动作协议引用
