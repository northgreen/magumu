# 提示词预设

预设将模板展开为普通用户消息或草稿，不修改系统提示词或扩大工具权限。
模板中的 shell 语法保持字面量，展开过程只读取可信目录中的文件。

## 放置位置

- 全局：标准配置目录下的 `presets/`，Linux 默认 `~/.config/magumu/presets/`
- 项目：已信任项目的 `.magumu/presets/`

角色正文常放在 `prompts/` 并通过 `system_prompt_file` 引用；这两类目录独立。
应用不会把已有角色文件解析为预设，也不会自动改写用户目录。
发布包的 `presets/review.md` 可复制到上述目录作为起点。

## 文件格式

查看、重载和使用：

```text
/prompt list
/prompt show review
/prompt reload
/prompt use review -- "agent/src" "权限与清理"
/prompt:review "agent/src" "权限与清理"
```

使用带 YAML 元数据的 Markdown，正文与参数声明分开：

```markdown
---
name: review
description: 检查指定范围
parameters:
  - name: target
    description: 审查目标
  - name: focus
    default: 权限与清理
---
请检查 {{target}}，重点关注 {{focus}}。
```

调用使用位置参数，含空格的值加引号。`{{name}}` 为明确占位符，
`{{{{name}}}}` 输出字面量 `{{name}}`；参数内容只替换一次。
缺参、多余参数、未知字段及无效元数据明确报错。

目录和 Slash 候选只保存名称、说明、参数及位置，正文在调用时读取。
重载失败保留旧目录；代次或文件元数据改变后，旧候选拒绝执行。
切换项目或撤销项目信任后，原项目的预设不会继续对其他工作区可见。
