# 模型目录与选择（2026）

应用的模型须显式配置；未配置模型时可以打开调度台和配置引导，生成返回
`NoAvailableModel`，历史仍保留。`--memory` 只关闭磁盘历史

## 从 Pi 导入

```sh
magumu config models import-pi --out ./models/pi.catalog.json
magumu config models list --source ./models/pi.catalog.json
magumu config models show openai/gpt-4.1 --source ./models/pi.catalog.json
```

默认发现本机 Pi。也可用 `--source PATH` 选择安装包、agent 目录或离线 JSON
文件。多个安装冲突会列出候选，须明确选择。没有输入时给出诊断，不下载文件

Pi 1.5.2 的内置目录来自安装包中的纯 JSON manifest v6；覆盖顺序为内置目录、
较新缓存、用户覆盖。导入结果自包含，后续运行无需 Pi 或 Node。导入不运行
JavaScript、扩展或鉴权命令，也不会把连接地址、头值或凭据写进输出

输出显示来源顺序、新增/更新数量及跳过的字段名，成功校验后原子替换。
同一输入重复导入保持修订和内容一致。未知能力和复杂阶梯报价保留未知

## 配置与编辑器

字段说明和约束统一来自所属 Schema，可直接导出中文参考与编辑器文件：

Model/Provider 设置与目录字段归 `magumu_model`，应用配置由 app 聚合，
角色默认选择和业务命令由 `magumu_orchestration` 承接。当前聚合导出的配置定义名仍为 `agent`。

```sh
magumu config docs --component agent --out ./reference
magumu config schema --config ./config.json --out ./config.schema.json
magumu config check --config ./config.json
```

Schema 中的 `catalogs`、`metadata_from`、`name`、`default_model` 说明是配置
的唯一字段参考；预算与引用的跨字段校验由同一配置 Reader 完成

## 选择模型

```sh
magumu --config ./config.json --model proxy/org/model-id
```

```text
/model proxy/org/model-id
/model default
/model default proxy/org/model-id
```

启动选择仅用于新建 agent；已有会话保持有效的原选择。模型身份缺失时依次
尝试当前实例默认和按发布顺序的首个模型。选择结果与原因可从快照查询

`/model default` 查询默认及来源；设置仅影响之后的选择和回退，用户文件与
已有 agent 保持原样。在途请求保持冻结身份；鉴权、HTTP404、限流或断流
仍返回原错误，不触发模型身份回退

## 验证

```sh
cargo test -p magumu_model
cargo test -p magumu_orchestration --test model_catalog_properties
cargo test -p magumu --test model_catalog
node app/tests/model_catalog_jsonls.mjs
```

测试仅用合成目录、临时历史和回环 HTTP；真实安装导入验收通过隔离
`PI_CODING_AGENT_DIR` 读取安装包元数据，跳过用户 agent 数据
