# JSONLS 真实互操作验收

这是独立的 Node 开发测试包，不是应用运行依赖，需要 Node.js 20 或更新版本

Schema 是字段约束与中文说明的唯一来源，测试直接读取 Rust 导出文件，
不复制 Schema、字段说明或文档模型，也不读取用户配置和凭据

## 运行

先由主代理在仓库根目录运行 Rust 导出命令：

```sh
cargo run -p composition_config --example schema \
  > /tmp/next-config-schema-probe.json
```

然后安装锁定的开发依赖并运行验收：

```sh
cd config/editor-tests
npm ci
node verify.mjs /tmp/next-config-schema-probe.json
```

路径参数可以替换为其他同契约导出文件；省略参数、无法读取文件或断言失败时，
脚本打印中文错误并以非零状态退出。脚本自身不启动 Cargo

## 覆盖范围

通过真实的 `getLanguageService`、`configure`、`parseJSONDocument`、
`doComplete`、`doHover` 和 `doValidation` 验证：

- 空对象补全包含 `read_idle_ms` 和 Schema 中完整的中文说明
- 已有字段悬浮包含完整的 `description`
- 省略字段、正整数和 `null` 无诊断
- `0`、字符串、非整数及未知字段触发对应诊断，并定位到无效内容
- 在同一 Schema URI 更新说明，调用 `resetSchema` 后，
  原文档的悬浮和补全文档读取新说明
- 未登记 Schema URI 被拒绝，并产生加载失败诊断

Schema 请求只由内存 `schemaRequestService` 提供；没有 HTTP 或文件请求回退。
原始导出文件不会被修改，刷新测试只替换内存副本

## 依赖与边界

通过 `npm view <包名> version` 查询并精确锁定当前 `latest`：

- `vscode-json-languageservice`：`6.0.0-next.3`
- `vscode-languageserver-textdocument`：`1.0.16`

JSONLS 的 `latest` 当前本身带预发布版本号，不等于 `next` 标签。
`package-lock.json` 同时锁定传递依赖；`node_modules/` 已忽略

保留 JSONLS 默认诊断级别，不设置降级策略。这里验证语言服务的编辑器能力，
不启动完整 VS Code/LSP 进程，也不替代 Rust 标准校验器及业务语义测试。
JSONLS 是否支持其他 Draft、格式或组件组合不在该试点断言范围内
