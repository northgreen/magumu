# 保留式显示树

显示树是统一的底层显示数据，不是富文本标记或Document简写。节点有稳定身份，布局、主题和各Window的视口彼此独立

Document/Markdown/Tree-sitter/卡片/表格/工具展示是上层适配器，产生语义文本页后使用同一个Tree/Engine/Layout/paint底座；不存在正文Paragraph回退路径。Surface允许组件直接拥有树；提交Document或纯文本会撤销旧Surface的活动内容身份，不同时占用Buffer

## 组件与配色边界

- 内容组件向 `ui.highlights/v2` 声明Declaration列表，不允许携带颜色或默认链接
- 节点只保存 `highlight` 引用，不允许内联Style或颜色
- `ui.theme/v2` 只读；独立的 `ui.theme_control/v2` 才能替换主题
- 普通组件清单不能要求theme_control，也不能替换高亮目录或主题基础权威
- 原生可信宿主可明确装配配色提供者；内容组件不会因此获得控制能力

宿主内置Catppuccin Frappe作为默认与退役回退；命名主题经ui.theme_registry/v1注册，UI列表与选择共用Appearance注册表。官方theme-module激活时注册latte/mocha/macchiato/legacy，ThemeDefinitions的ui.theme_definitions/v1用于静态导出与装配身份。选中注册主题退役时，宿主保留用户覆盖和颜色模式，编译frappe后按注册token与revision复核并提交回退。

保留名provider沿用实时快照路径：ui.theme_provider/v2.snapshot()返回Theme，默认v2提供者使用Frappe；Lua/原生组件可按相同契约提供快照。provider模式下v2按身份变化或显式重载读取，v3以轻量revision与结构化ProviderSnapshot支持同一提供者内部更新。坏候选保留有效画面，同一坏代次/revision采用负缓存；提供者卸载保留最后有效配色，v3卸载时抑制已有默认v2自动接管。完整入口和覆盖规则见[主题指南](THEMES.md)

加载Lua运行时后可直接运行：

```text
/component load app/components/scene.json
/component load app/components/theme.json
```

scene组件声明example.panel.*并创建布局；theme组件激活时注册example-theme，加载后使用`/theme select example-theme`选择配色。两者分别持有各自能力，执行只涉及界面状态。

## Surface API

通过 `ui.desktop/v3.attach(key,title)` 取得自己的Buffer，再调用 `buffer.surface()` 返回 `ui.surface/v2` 对象

```text
surface.revision() → u64
surface.commit(Batch) → 新树revision
```

树revision与Buffer revision分别管理。一次树提交会推进Buffer revision；配色变化不会修改其中任何一个

以下JSON只说明数据结构，不是请求文本。实际Batch、Edit、Node、Content和Geometry使用稳定名义Record/Variant，Rust客户端直接接DTO，Lua通过通用record/variant构造同一协议。完整规则见[PROTOCOLS.md](PROTOCOLS.md)

```json
{
  "revision": 0,
  "edits": [
    {
      "op": "put",
      "node": {
        "id": 1,
        "highlight": "example.title",
        "content": {"kind": "text", "runs": [{"text": "标题"}]}
      }
    },
    {"op": "root", "id": 1}
  ]
}
```

提交前，内容组件调用高亮目录：

```text
ui.highlights/v2.declare(Vec<Declaration>)
```

`declare`的回执属于调用组件，退役时撤销其声明；不删除独立主题的赋值。`snapshot()`提供声明及未赋值组列表。共享语义组可以由多个组件分别声明，各自生命周期独立

## 节点与事务

- `text`：`runs`为`{text, highlight?, groups?}`数组；`groups`按顺序组合，最多16项，须分别声明。`overflow`为`wrap`、`word_wrap`、`clip`或`ellipsis`；Document使用保持终端Paragraph词边界规则的`word_wrap`
- `row` / `column`：`children`为节点ID数组，`gap`为终端单元格数
- `box`：`child`、`padding`、`border`；背景来自高亮组
- `scroll`：`child`；节点中没有offset或follow状态

节点 `geometry`可设置`width`、`height`、`min_width`、`max_width`、`min_height`、`max_height`和交叉轴`align`。尺寸为`{"kind":"auto"}`、`{"kind":"cells","value":20}`或`{"kind":"flex","weight":1}`；对齐为`start`、`center`、`end`、`stretch`

更新操作为`put`、`remove`、`root`、`clear`。校验整个候选树后一次性提交，失败不更新节点或revision。允许同批移动子节点；最终必须是一棵完整的树，禁止循环、共享子节点、悬空引用和未连接节点。删除父子结构时需同批移除所有相关引用，或使用clear

节点可携带`click`：

```json
{"id":1,"click":{"id":"example.inspect","version":1,"arguments":"inspect"},"content":{"kind":"text","runs":[{"text":"查看"}]}}
```

内容组件须先向ActionRegistry注册自己的动作，节点不能借用宿主或其他组件动作。Surface在计算池校验公开版本与参数Schema，提交前复核注册者和handler身份。点击命中最内层有click的节点（没有时向父节点查找），经同一个ActionRegistry异步执行，不直接调用组件回调

动作请求在已有window/buffer字段之外附加`node: {node, revision}`。排队和调用前核对原窗口、Buffer、内容owner、树身份、树revision及handler身份；画面过期或焦点转移不会把旧点击指向同名新节点。普通键位动作不携带node。每个节点动作参数最多64KiB，计入树载荷预算

节点ID为非零递增整数。仍存在的节点可原ID更新，已删除或clear过的ID不能复用，避免迟到事件指向新对象。不同Surface的相同ID与revision不代表同一显示树，缓存还核对独立场景身份

## 主题数据

主题由独立机制提交，组件声明不包含下列数据：

```json
{
  "palette": {"accent": "#76d7b4"},
  "groups": {
    "example.title": {
      "kind": "style",
      "foreground": "accent",
      "add": ["bold"]
    },
    "example.error": {"kind": "link", "group": "diagnostic.error"},
    "diagnostic.error": {"kind": "style", "foreground": "red"}
  }
}
```

`style`支持foreground/background和add/remove，效果名为bold/dim/italic/underline/reverse/strike。颜色接受调色板名称或终端颜色/十六进制颜色；链接目标必须存在，循环与同时添加/移除同一效果被拒绝

主题控制接口为`replace(expected_revision, Theme)`，先在计算池编译，提交前复核revision。任何错误都保留旧主题。只读`snapshot()`返回ThemeSnapshot，包含主题和当前revision

未赋值的组保留基础/父级样式并出现在诊断列表中，不由内容组件偷偷补配色。主题切换只重新生成单元格，复用既有节点几何与文本流

## 资源与限制

树最多4096节点、64层、8MiB文本，每批最多8192项；类型化批次仍受8MiB载荷预算限制。单个Text最多65536片段，布局总共最多131072屏幕行；终端控制字符被拒绝，不作为ANSI执行

可信Document适配器有独立的源行预算：最多65536源行、65538内部节点，通常每64行合为一页，不能通过Surface获得这个扩大的节点额度。内容更新候选失败不发布节点或索引；窗口布局缓存只保留当前可见宽度与分页。词边界页按稳定前缀复用已有Placement和文本流，避免每次追加重复测量整段历史

Surface操作核对内容所有者代次和Buffer绑定；后台计算前后都复核，旧句柄不能转向同名新提供者。退役保留最后内容及用户窗口，拒绝新更新。纯绘制不调用组件、解析器或工作线程

每个Window/Buffer保留各Scroll的独立偏移；滚轮选择鼠标命中节点最内层的Scroll，点击可切换键盘活动滚动区。同一Buffer分割为多个窗口后滚动互不影响，切Tab不丢失视口，关闭窗口回收相应状态。过滚在输入时按已经显示的边界夹紧，几何或内容已改变但新画面未准备时不将旧命中重定向到新节点

内置内容只声明/引用语义组。实际色值与默认链接全部位于独立theme_provider；解析、节点和几何缓存均不依赖主题。列表与编辑输入的窗口状态仍由Desktop管理，节点不获得业务控制能力

## 验证

- `cargo test -p magumu_tui scene::`：原子事务、图校验、ID/场景隔离、伸缩、Unicode、背景、剪裁、独立滚动和布局缓存
- `cargo test -p magumu_tui --test appearance`：实际core调用的授权分离、主题失败原子性及声明清理
- `cargo test -p magumu_tui --test scene_surface`：实际Buffer/Surface与终端单元格，颜色切换不改树revision，退役保留画面并拒绝迟到更新
- `cargo test -p magumu_tui --test semantic_content`：实际内置对话、用户/工具卡片、Markdown、Tree-sitter和文件工具展示换色；正文/解析/高亮/布局计数不变，paint增加
