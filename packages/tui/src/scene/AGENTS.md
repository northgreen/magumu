# 保留式显示数据

本目录管理纯拥有型显示数据，不依赖Desktop、脚本VM、core调用者上下文或终端句柄。颜色不得进入Node、Run或Declaration；实际颜色只来自highlight::Theme

Batch/Edit/Node/Content/Geometry及高亮/主题类型使用显式稳定身份的ComponentValue，业务接口主版本2。Action.arguments是无能力的严格JSON数据子集，直接映射Data/Value，不经过文本或Serde DTO中转；类型化批次仍保留数量/载荷预算

- tree.rs：稳定NodeId、批次revision、候选图验证、祖先失效版本。Tree.identity是共享的独立场景标记；不同Surface相同ID/revision不能共享缓存，清空不重置高水位
- NodeCheck仅复用Arc身份相同节点的局部载荷/组引用校验；每次仍检查当前声明能力、完整图结构、总载荷与节点边界。缓存可跨候选快照共享但不能改变业务状态；错载荷、撤销声明与失败分支必须回归，不能以命中缓存跳过能力复核
- highlight.rs：组件声明只有name/purpose；独立Theme编译调色板与组链接。ResolvedTheme与Tree版本分离，缺失赋值保留基础样式并可查询。不能让声明接口设置颜色或默认链接
- highlight/capability.rs：终端能力捕获与auto/truecolor/256/16/mono量化只变paint样式。ResolvedTheme共享不可变样式表，各Window用with_focus选择ui.selected视觉状态，不能把焦点或颜色塞入几何key。主题JSON的palette/groups重复键必须拒绝
- flow.rs：字素与文本测量，跨Run拼接后识别组合字素，不按样式边界切开emoji。片段只保存组名；物理折行与源码分开，不修改原始字符串
- text.rs：上层Document/Markdown使用的语义Line/Span/Style，Style共享组引用且只在paint时解析主题；不使用Ratatui颜色字段编码语义ID。word_wrap.rs保持文档词边界折行及source_line索引
  WordWrap入队前须计入当前完整字素宽度；四列tab展开为布局空格。
  一列视口的双宽字显示占位符，原始Run保留。paint及缓存复制均只写完整字素，
  不能因WordWrap允许越过clip；缩放旧帧也受当前Window.content_rect裁剪。
- word_wrap对单一样式、显示列宽已容纳整行且没有控制符的源行直接组装片段；
  需要折行、多Run跨字素、tab/CR等输入沿原算法。中文按Unicode显示宽度判定，
  不能用UTF-8字节数代替自然宽度。128组差分验证样式、空白和source_line。
- layout.rs：每个Window独立Engine与滚动状态；缓存以场景身份、节点/祖先版本及约束为依据，主题不参与。Region使用带符号内容坐标，只有剪裁后才转为终端坐标；显式约束可溢出父级但不能越过clip绘制
- 非Flex文本的测量缓存忽略不参与计算的父级可用高度；Flex文本、容器和Scroll保留完整高度约束。后台场景缓存共享只读Engine，真正重新布局时才写时复制，主题重绘不复制整个测量图。所有Placement及嵌套Scroll命中仍完整保留
- paint.rs：只读Tree/Layout/ResolvedTheme生成可见单元格，拒绝错场景/错revision。父组样式继承，子组覆盖；宽字占位格背景须恢复。布局总行数与节点/深度/文本载荷均有边界

paint每帧仅为有后代的容器建立继承样式索引，空可见区域在文本/边框访问前跳过；离屏节点自身的高亮缺失诊断仍保留。不能按父容器可见性跳过后代：溢出与独立Scroll的裁剪由各Placement决定

实际core接口见components/appearance.rs及surface.rs；实际后台排版/着色提交见render/scene_jobs.rs。不要为了调用便利把Ui的RefCell借用带入计算池或跨await，也不要把旧Surface默默转到新内容所有者

Document/Markdown/工具内容统一进入Tree/Engine/Layout/paint；render/wrapped.rs只维护语义页适配、源行索引和可见Layout裁切。通用Surface仍受4096节点限制；可信Document适配单独允许65536源行展开的内部节点，不能扩大公开协议权限。Engine.document复用稳定页Placement，不重跑通用Flex测量；所有后台错误保留最后画面

workspace/scene.rs保存每个Window/Buffer的活动Scroll和偏移，点击/滚轮使用已展示的Layout命中最内层Scroll；不把这些状态写入共享树。Node.click只是动作数据，组件归属/参数/原目标复核与异步派发归components/scene_actions.rs和ActionRegistry。完整接口与当前边界见doc/dev/tui/SCENE.org
