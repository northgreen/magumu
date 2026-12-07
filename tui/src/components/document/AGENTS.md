# 文档与历史校验边界

`Document` 是扩展交付的独立 8MiB 载荷；`NativeSlot` 使用受管调用
交付原生文档。历史范围保留块锚点，用户可见分页由 `Document.pages` 表达

`history.rs` 的 `HistoryCache` 维护完整受检来源和取消后的纯净前缀：

- 来源身份由 `Weak<Vec<Line>>` 升级及 `Arc::ptr_eq` 核对，写时修改
  或来源释放后重新检查
- 前缀只包含已完成单行预算检查、且内容无需清理的连续行；遇到需清理
  的行即停止扩大可复用前缀
- 取消可保存纯净校验进度；完整文档仍须经过全文检查与最终取消检查
  才可发布，其他错误沿原类型返回
- 完整缓存和进度缓存共享 32MiB 计费及 4096 条目上限；驱逐只影响复用率
- `checked_lines` 记录新完成检查的行，`reused_lines` 记录实际跳过的受检行
- 真实 worker 名额随计算收尾释放，外层超时保留既有取消与排空顺序

针对该边界运行：

```sh
cargo test -p magumu_tui --lib history -- --test-threads=1
cargo test -p magumu_tui --test history_capacity -- --test-threads=1
```
