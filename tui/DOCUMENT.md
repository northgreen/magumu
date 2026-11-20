# Buffer内容格式

组件通过 `buffer:document(revision, json)` 提交结构化内容，更新必须携带当前 `revision`。显示结果与工具原始输出分开，文档不包含可执行终端命令

## 样式与块

`lines` 表示样式行，`items` 表示列表，`pages` 表示分页。需要卡片背景和内边距时使用 `blocks`，不能同时设置其他三个非空正文字段

```json
{
  "blocks": [
    {
      "kind": "card",
      "padding": 1,
      "style": {"background": "#1c2c31"},
      "lines": [
        {"spans": [{"text": "用户", "style": {"foreground": "#76d7b4", "add": 1}}]},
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

- `foreground`、`background` 接受颜色名或 `#RRGGBB`
- `add`、`remove` 使用Ratatui文字效果位；`1`表示粗体
- 行可设置 `alignment: "left" | "center" | "right"`
- 卡片 `padding` 默认1，范围0～4；上下各留一行背景，极窄窗口自动缩减左右内边距
- 卡片内容按字素折行，不切开中文或emoji组合；宽度小于字素自身宽度时显示占位字符
- 背景、内边距和折行均计入滚动高度，不是脱离正文的覆盖浮层
- 同一个Buffer在不同宽度窗口中独立排版，`text()`不包含布局添加的空白

块文档最多4096块、合计65536源行，结构化载荷最多8MiB。未知字段、非法样式、混合内容格式和越界内边距都会明确报错；控制字符被替换，不作为ANSI执行
