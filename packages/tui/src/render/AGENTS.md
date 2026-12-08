# 对话排版与绘制

绘制只读取已准备内容，不调用脚本、模型、解析器或工作线程。窗口几何与视口属于Desktop；共享正文不存窗口宽度

Tasks 的泳道依赖图由 `../task_graph.rs` 及其子模块投影权威快照，直接依赖、
继承门控和拆分汇合共享实际前置边；计算池按窗口宽度与选择准备布局。
拓扑顺序与真实任务 ID 分开保存，导航及鼠标管理始终定位同一节点。

- `content.rs`及`content/`：快照到语义块；完整快照替换前比较原文前缀并截断派生后缀，历史缓存只持块和消息结束位置，不复制Message。工具摘要JSON在计算池生成
- `markdown.rs`及`markdown/`：正式Markdown解析和静态Tree-sitter grammar/query；缓存只持语义组引用，不持Ui借用或实际色值。稳定历史不重复解析，流式未闭合代码只重新分析尾部32行；围栏闭合及最终消息必须完整解析。未知语言和超过64KiB的代码只降级语法捕获，不截断源码

Markdown缓存按展开容量保守计费（包含source、块/行/片段及样式字符串），常驻总量8MiB/256项；不能仅按source长度计费。活跃版本仅按Run身份替换，不能凭相同前缀认定同一个流。prepare返回的Prepared租约须覆盖整个内容投影批次；超预算结果与本批被淘汰项只由租约保活，全局仅保留弱引用。历史持有的Arc不计作缓存独占空间，淘汰不能改变其正文与最终高亮

Mermaid阴性结果属于同一正文版本的Entry，沿用其容量预算与租约；新版本的标记扫描在计算池执行。跨chunk标记、大小写和编辑均以完整新版本重新判定
- `blocks.rs`：卡片/表格上层适配，补充语义背景组与padding；原生块共享不可变Arc行，实际内容由scene节点布局/绘制
- `blocks/table.rs`：Table保留列/单元格语义，按各Window宽度分列与换行，过窄转字段列表；不能先拼成含分隔符的一条文本后裁剪。Card.children共享一个宿主卡片背景，严格校验后才能进入布局
- `wrapped.rs`：按最多64个左对齐源行构造保留式Text页，保存真实Tree/Engine/Layout和源行前缀索引；稳定页共享节点与文本流。窗口滚动只裁切已有Layout并调用scene::paint，不再使用Paragraph正文旁路；主题只影响单元格帧，不进入内容/几何缓存键
- `layout_jobs.rs`：只把拥有型正文、索引和几何键送计算池。后台完成后核对Buffer revision和窗口/分页几何，迟到任务不能同步重算新内容或覆盖新视口
- `layout_jobs.rs`与`scene_jobs.rs`共用Application计算预算；旧布局与单元格
  使用Arc共享，修改副本在工作任务内完成。资源准入失败保留旧画面。
- `scene_jobs.rs`：Surface树的布局与着色在计算池完成，前台只复制已准备单元格。主题版本独立，只有主题变化时复用原Layout；几何、内容或窗口视口变化才重新布局。失败保留最后画面并按内容/几何负缓存，不因滚动重复尝试坏树；后台错误不能直接终止主UI。缓存随不可见窗口回收，不能无限积累大画面

DocumentFrame和Surface单元格key包含Window焦点，几何复用判断不包含焦点；ui.selected在paint时选择focused/unfocused组，边框使用ui.border.focused/unfocused。主题/焦点变化不能重建正文或Buffer/tree revision

切Tab保留最后成功DocumentFrame及同宽WrappedLines，避免切回长历史时重新全量
排版。隐藏帧最多16份，隐藏布局最多16键并以展开源行保守收费128MiB；关闭窗口/
Buffer立即释放对应条目。正文revision、宽度、分页、视口及主题仍按原键失效，
主题只重新paint。预算只限制派生缓存，保留完整业务历史。

BlockLayout及WrappedLines用Arc共享不可变单行，候选只复制行指针索引，稳定
历史前缀保留实际行身份；改变的后缀重新排版，旧成功布局继续供绘制和锚点读取。
正文revision正在准备时，同owner/Buffer/几何/视口/主题/焦点的成功单元格帧
继续直接复制；新owner或视觉键变化不能命中旧帧。新成功批次才替换其内容。

WordWrap对单一样式且显示宽度容得下的完整源行直接组装TextRow，含中文时
按Unicode显示列判断。多Run跨字素、控制符及需要折行的输入走原词边界算法，
128组Unicode差分保持来源行、样式、空白和折行语义。
折行须计入新字素的完整宽度，tab按四列stop展开；卡片/表格采用同一tab规则。
Document和Surface成功帧复制只写当前content_rect内的完整字素。旧帧fallback
须复核Buffer及provider，缩放过渡不能借外框宽度覆盖分隔线或终端末列。

输入滚动使用最近已展示画面的scroll_bounds，不能为了夹紧边界在收键路径重新计算长文换行。新的排版完成前，旧索引/单元格继续可读，避免空白和回弹。宽字的占位格背景需补回，防止卡片出现样式孔洞

非follow视口在布局提交时以旧块/块内逻辑行重新定位，使用提交时最新 scroll，不沿用任务启动时的位置。几何变化时先拒绝整个迟到结果，再更新缓存，避免用新缓存覆盖了恢复锚点所需的旧索引。窗口缩放与上方工具卡片变高必须保留阅读块；follow才追到底部

conversation中的工具占位使用Message.run+call_id，ToolIndex一次索引避免逐消息扫描全部调用。终态卡片共享缓存，展示目录更新须清除相应卡片缓存。旧消息不能唯一匹配时保留历史回退，不猜测当前同名工具。卡片命中只读与已准备版本一致的布局；F5固定原调用，不能转到后来复用ID的Run

原生载荷大小用document/sizing.rs按外部JSON格式精确计数；不能因为高亮片段多而退回整文档JSON序列化和颜色解析往返。计数结果必须有与真实序列化一致的测试

性能验证除普通文本，还必须包含未闭合长代码块。显式基准：

```sh
cargo test -p magumu_tui --test input_latency -- --ignored --nocapture
MAGUMU_TUI_BENCH_CODE=1 cargo test -p magumu_tui --test input_latency streaming_scroll_latency -- --ignored --nocapture
MAGUMU_PTY_CODE=1 python3 packages/app/tests/pty_stream_scroll.py
```

分别报告完整内容准备耗时、UI线程调度延迟、真实单键到屏幕延迟，不把后台耗时下降冒充输入延迟下降。基准不以机器速度设功能门槛，PTY需检查实际VT屏幕、代码着色、滚动锚点、最终原文与终端恢复
