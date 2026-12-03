# 可选指令与技能格式

本组件随官方包提供，在原应用组件图中运行；`documents.optional_formats`
控制其启动装配，默认开启。源码运行缺少官方发布清单时只使用内置Markdown和Org

Reader解释文件身份、文档头及原文边界，指令正文完整保留，技能与预设剥离文档头
后保留原始正文。其接口只接收已授权文本和格式名称，位置由来源宿主绑定

## 元数据写法

下列写法分别声明同一个`name`字段，`description`、`path`、
`disable-model-invocation`和`parameters`沿用相同形式：

| 扩展名 | 文件顶部元数据行 |
|---|---|
| textile | `p(name). review` |
| rdoc | `name:: review` |
| creole | `<<name review>>` |
| wiki、mediawiki | `<!-- name: review -->` |
| rst | `:name: review` |
| asciidoc、adoc、asc | `:name: review` |
| pod | `=for name review` |

技能和预设要求`name`与`description`；布尔字段只接受`true`或`false`。
元数据区在首个普通正文行结束，该行仍属于原文；POD也支持`=pod`、空行和
`=cut`边界。`parameters`是严格YAML参数数组，参数字段为`name`、
`description`及可选`default`。文档头最多16KiB，重复字段或未知业务字段返回
`InvalidMetadata`，超限返回`TooLarge`，未知扩展名返回`UnsupportedFormat`

格式发现通过受管`documents.reader/v1.describe`获取真实扩展名目录，宿主拒绝
与内置格式重叠或重复的目录。`read`使用固定拥有型DTO，正文保持原文件连续后缀；
位置和根权限均由宿主再次校验。相同目录的同一指令入口出现多个格式会报歧义

## 生命周期与发布

同源`Formats`组件的业务库为rlib；同包[`module.rs`](module.rs)作为独立
cdylib example导出`magumu_document_formats_module`，复用`ComponentModule`
和唯一Application。在工作区根构建：

```sh
cargo build -p magumu_document_formats --example magumu_document_formats_module
```

开发库位于共享`target/debug/examples/`，release库位于`target/release/examples/`。
发布规格`app/distribution.json`以format 2的`build_targets`绑定此example，
装配后仍位于`modules/`，发布清单保持format 1。
官方清单核对常规文件、大小、权限和SHA-256，加载器在冻结映像上再次验证摘要

实现仅依赖协议、组件兼容层和静态链接的YAML字段解析库；完整离线依赖随库链接。
用户配置声明由`document-reader::Settings`生成，包中提供`documents.schema.json`
与配置参考。关闭Application时排空调用及代码租约，实例退役后的旧调用返回明确错误
