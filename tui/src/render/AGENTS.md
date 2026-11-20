# 对话排版与绘制

绘制只读取已准备内容，不调用脚本、模型、解析器或工作线程。窗口几何与视口属于Desktop；共享正文不存窗口宽度

- `content.rs`及`content/`：快照到语义块；稳定历史按Message内容比较前缀，工具摘要JSON在计算池生成
- `markdown.rs`及`markdown/`：正式Markdown解析和静态Tree-sitter grammar/query；缓存为拥有型数据，不持Ui借用。稳定历史不重复解析，流式未闭合代码只重新着色尾部32行，临时颜色允许随语法补全改变；围栏闭合及最终消息必须完整解析。未知语言和超过64KiB的代码只降级着色，不截断源码
- `blocks.rs`：卡片的字素折行、背景和padding，原生块共享不可变Arc行。文本行不提前全量折行，继续交给WrappedLines可见范围索引
- `wrapped.rs`：逻辑行到屏幕行前缀索引；索引和源行使用Arc，使后台更新保留前台旧索引。滚动备用绘制只复制可见附近行，禁止先克隆整份正文再丢弃
- `layout_jobs.rs`：只把拥有型正文、索引和几何键送计算池。后台完成后核对Buffer revision和窗口/分页几何，迟到任务不能同步重算新内容或覆盖新视口

输入滚动使用最近已展示画面的scroll_bounds，不能为了夹紧边界在收键路径重新计算长文换行。新的排版完成前，旧索引/单元格继续可读，避免空白和回弹。宽字的占位格背景需补回，防止卡片出现样式孔洞

原生载荷大小用document/sizing.rs按外部JSON格式精确计数；不能因为高亮片段多而退回整文档JSON序列化和颜色解析往返。计数结果必须有与真实序列化一致的测试

性能验证除普通文本，还必须包含未闭合长代码块。显式基准：

```sh
cargo test -p next_tui --test input_latency -- --ignored --nocapture
NEXT_TUI_BENCH_CODE=1 cargo test -p next_tui --test input_latency streaming_scroll_latency -- --ignored --nocapture
NEXT_AGENTS_PTY_CODE=1 python3 app/tests/pty_stream_scroll.py
```

分别报告完整内容准备耗时、UI线程调度延迟、真实单键到屏幕延迟，不把后台耗时下降冒充输入延迟下降。基准不以机器速度设功能门槛，PTY需检查实际VT屏幕、代码着色、滚动锚点、最终原文与终端恢复
