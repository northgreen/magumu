# Skills

Skills 是按需读取的指导资料，不授予工具、文件、进程或管理权限

## 发现与信任

默认发现标准配置目录下的 `skills/**/SKILL.扩展名`，以及经 CLI
`--trust-project` 批准的当前工作树 `.magumu/skills/**/SKILL.扩展名`，
可用扩展名见[文件格式](#文件格式)
标准配置目录遵循 [配置来源规则](CONFIGURATION.md)，例如 Linux 的
`$XDG_CONFIG_HOME/magumu`

额外根由 Skills 自己的严格 Schema 声明：

```json
{
  "skills": {
    "paths": ["./team-skills"]
  }
}
```

相对路径以声明它的配置文件所在目录解析，数组整体覆盖，最多 32 个非空路径
`skills` 拒绝未知字段、错误类型和 `null`；它由独立限域 Reader 读取，
不会加入 agent 的中央配置字段

优先级为全局根、额外根的配置顺序、可信项目根；每个根内按路径排序
相同规范文件路径只保留一次，同名冲突保留首项并在列表中显示两个来源
最终元数据按名称排序，与目录遍历顺序无关

目录软链及文件软链须留在批准根内，默认项目根还须留在批准工作树内
软链循环会去重，断链及越界明确报错；合作式边界沿用来源读取器的约束，
同时改写文件系统的恶意进程并非隔离沙箱覆盖范围

另一个工作树只获得已冻结的全局与宿主额外根，不继承当前项目的批准
可信宿主通过受管 `app.skills/v1` 撤销项目信任时，项目项及来自项目配置层的
额外根立即失效；即使随后重读失败，旧项目项也无法再次使用
普通组件清单无法申请这个宿主接口

## SKILL.md 格式

```markdown
---
name: audit
description: 检查公开接口与权限边界
disable-model-invocation: false
---
按任务范围核对接口、测试和实际错误分类
```

`name` 必填，1–32 个 ASCII 字母、数字、连字符或下划线
`description` 必填，空白折叠后的单行说明最多 512 UTF-8 字节
支持 YAML 引号与折叠文本；重复键、未知字段及错误类型均拒绝
`disable-model-invocation: true` 使该项从模型系统目录中隐藏，仍可由用户显式使用
可选 `path` 仅用于声明完整规范文件位置，必须与实际发现位置一致，不能重定向读取

每个文件最多 2MiB，frontmatter 最多 16KiB，每次发现最多 4096 个目录项，
最终最多 256 个胜出技能；超限或非法文件让本次加载失败，不发布部分目录
发现阶段只解析各格式的元数据，正文在显式展开时读取与校验

## 命令与请求

- `/skill list`：显示冻结目录、位置、开关与冲突来源
- `/skill show NAME`：只查看该项元数据
- `/skill reload`：显式重读；失败保留旧目录，成功后刷新动态别名与候选代次
- `/skill use NAME -- args`：显式展开正文并提交普通用户消息
- `/skill:NAME args`：Pi 风格入口，与 `use` 共用同一展开实现

两种入口仅消费分隔位置的一个空白，其余参数字节、引号、缩进和尾部空白保留
正文移除对应格式的元数据头，保留原始正文，附带技能名称、规范来源路径和相对路径基准
这段内容与参数提交为普通用户消息，创建会话轮次（Turn），进入用户历史及 Journal，
沿用普通轮次的排队、取消和恢复；显式 Task 由独立任务入口创建
正文里的 `@路径` 保持字面数据，选中的图片附件仍沿用普通用户提交路径

列表、show 和候选接受都不会创建 Run、请求模型或执行工具
命令语法与参数补全共用 `CommandSyntax`；补全只返回元数据，接受时复核代次
重载撤回旧别名，旧请求无法命中同名新注册；正文展开也复核目录代次、
实时信任、规范路径与当前元数据，变更会明确拒绝并要求重新加载

模型的 system 稳定前缀只包含可调用项的 name、description、location，
没有技能正文及重载计数；相同元数据或仅正文变化保留 Prompt Cache 前缀，
元数据变化通过现有物化签名重建代次
普通文件读取仍受角色工具白名单和工作区边界约束；全局文件位于工作区外时，
可由用户显式 `use` 展开，目录本身不会扩大 `fs.read` 的读取范围

## 验证

2026 年本地验证入口：

```sh
cargo test -p magumu --test skills --test skill_commands
cargo test -p magumu --test instruction_requests
MAGUMU_BIN=/absolute/path/magumu python3 app/tests/pty_skills.py
```

PTY 测试使用隔离 HOME、合成技能、本地 HTTP 模型及实际 Journal 重启，
检查元数据请求、按需读取、两种显式使用、零请求补全、只读角色权限、
正文变更的前缀稳定性、元数据变更及旧别名撤回，不访问付费服务

## 文件格式

共支持 15 种扩展名：内置 `md/markdown/mdown/mkdn/org`；官方发布物的
可选 Reader 提供 `textile/rdoc/creole/wiki/mediawiki/rst/asciidoc/adoc/asc/pod`。
文件名为 `SKILL.扩展名`；可选格式由 `documents.optional_formats` 控制，默认开启。
元数据采用各格式的原生属性、字段或注释写法，见[格式说明](../../document-formats/README.md)。

技能文件名支持`SKILL.md`、`SKILL.markdown`、`SKILL.mdown`、`SKILL.mkdn`
与`SKILL.org`；Markdown别名共用YAML文档头。Org使用文件顶部元数据：

```org
#+NAME: review
#+DESCRIPTION: 检查当前变更
:PROPERTIES:
:DISABLE_MODEL_INVOCATION: true
:END:

原始Org正文
```

`#+PROPERTY: NAME review`同样有效，`path`如声明须等于规范来源路径。
正文按原格式传入，元数据目录保持惰性加载与原有generation、撤权规则。
