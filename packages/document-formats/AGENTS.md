# 可选文档格式组件

Formats为无宿主依赖portable Component；扩展名发现与元数据解析均由本组件拥有。
正文保持原始文本后缀，元数据写法以README为准。实现版本参与指令集合指纹。
新增格式须覆盖生成的Unicode正文、重复字段、布尔值、预算与真实core退役。

业务库为rlib；薄ABI入口位于同包module.rs，以独立cdylib example
magumu_document_formats_module构建；普通app仅依赖document-reader协议。
构建命令：
`cargo build -p magumu_document_formats --example magumu_document_formats_module`。
开发产物位于共享target/debug/examples/，安装到发布根modules/。
组件始终装入调用方唯一Application，文件授权及读取只由packages/app/src/sources执行。
