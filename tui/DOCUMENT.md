# Buffer内容格式

组件通过 `ui.buffer/v3.document(revision, Document)` 直接提交结构化值，更新必须携带当前 `revision`，不传JSON字符串。稳定名义类型为`ui.document/v2`，完整调用与枚举表示见[结构化协议](PROTOCOLS.md)。Document是保留式显示树的上层适配器；内置对话、Markdown、代码、列表、卡片与工具展示均使用scene的节点、布局和单元格绘制。显示结果与工具原始输出分开，文档不包含可执行终端命令

## 样式与块

`lines` 表示样式行，`items` 表示列表，`pages` 表示分页。需要卡片背景和内边距时使用 `blocks`，不能同时设置其他三个非空正文字段

下列JSON仅说明内容结构。实际协议使用具名Record/Variant；所有字段须明确存在，不能依赖Serde默认值。Rust客户端可直接使用Document、DocumentBlock及Default构造完整DTO

```json
{
  "blocks": [
    {
      "kind": "card",
      "padding": 1,
      "style": {"groups": ["user.surface"]},
      "lines": [
        {"spans": [{"text": "用户", "style": {"groups": ["ui.title"]}}]},
        {"spans": [{"text": "这是一段卡片内容"}]}
      ]
    },
    {
      "kind": "text",
      "lines": [{"spans": [{"text": "普通正文"}]}]
    }
  ]
}
```

- 新组件的样式只使用 `groups`，按顺序组合高亮组；内容组件向 `ui.highlights/v2` 声明组名与用途，颜色与效果由独立 `ui.theme_provider/v2` 定义，见[SCENE.md](SCENE.md)
- 行样式先于片段样式组合，父卡片背景继承；Markdown嵌套强调与Tree-sitter捕获保留语义组，不在解析缓存中保存颜色
- 外部输入的 `foreground/background` 任何非空值均拒绝，包括终端命名色。空字段只保留结构形状，不授予颜色能力；非零 `remove` 同样拒绝。宿主原生旧颜色适配仅转换用途组，`add`效果位适配成 `text.*` 组，新组件只用语义组
- 行可设置 `alignment: "left" | "center" | "right"`
- 卡片 `padding` 默认1，范围0～4；上下各留一行背景，极窄窗口自动缩减左右内边距
- 卡片内容按字素折行，不切开中文或emoji组合；宽度小于字素自身宽度时显示占位字符
- 背景、内边距和折行均计入滚动高度，不是脱离正文的覆盖浮层
- 同一个Buffer在不同宽度窗口中独立排版，`text()`不包含布局添加的空白

卡片可用 `blocks` 放置子块，与自身 `lines` 按顺序展示，共用一个外层背景。子块可包含表格，避免工具标题、参数与结果被拆成多张卡片

```json
{"blocks":[{"kind":"table","headings":[{"spans":[{"text":"名称"}]},{"spans":[{"text":"值"}],"alignment":"right"}],"rows":[[{"spans":[{"text":"alpha"}]},{"spans":[{"text":"中文和长内容自动换行"}]}]]}]}
```

表格最多32列、4096行，行的单元格数必须与表头一致；每个单元格是样式行。宽窗口分配列宽并折行，窄窗口改为“字段名: 内容”，不丢列。Markdown同样使用这个语义表格，改变窗口宽度不重新解析Markdown

块文档最多8层、4096块（含子块）、合计65536源行（表格按单元格计），结构化载荷最多8MiB。工具展示最多7层，为宿主外层卡片预留1层。未知字段、非法样式、混合内容格式、错列数和越界内边距都会明确报错；控制字符被替换，不作为ANSI执行

内置会话的完整历史不是一个对外Document载荷：一次性原生槽按连续源行范围处理正文，通常每批最多1024行、512KiB，较长单行独占一批且仍受8MiB限制。宿主保留完整历史及原有块边界，各Window继续使用连续坐标滚动；这些范围不会变成用户可见的`pages`。外部组件提交Document时仍遵守上述总量预算。不可分单行超限会显示容量错误，修正内容后提供者可继续工作

Markdown共享缓存按展开后的块、行、片段、文本及样式容量保守计费，常驻预算8MiB、最多256项。同一个Run的活跃正文只保留最新版本；稳定历史仍共享不可变排版。当前投影批次通过临时租约保护被淘汰或超预算的结果，批次结束后释放，不能因缓存预算降级最终正文的完整解析

显示适配按最多64个连续左对齐源行组成一个Text页，稳定页复用节点与文本流；居中/右对齐行独立成页。每个Buffer/窗口宽度/分页的布局与窗口视口分离，滚动只裁切已准备Layout，换主题只重新paint。`scene::statistics::snapshot()`提供实际正文投影、Markdown、Tree-sitter、布局与着色工作计数；`cargo test -p magumu_tui --test semantic_content`验证真正内置内容换主题时只有paint增加
