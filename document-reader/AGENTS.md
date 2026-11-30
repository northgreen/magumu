# 文档Reader协议

本目录只拥有固定DTO、生成合同与Settings声明。Input只含format/text/kind/
metadata_only，宿主先做信任、规范路径、常规文件、UTF-8及预算检查。
输出正文为原文本连续后缀；Instruction输出保持全文，metadata_only正文为空。
位置声明只用于核对，授权路径完全留在宿主。

可选格式实现位于document-formats，同源组件与薄cdylib共享固定合同。
普通宿主依赖此协议，避免链接可选格式实现。新增配置通过所有者Schema注册。
