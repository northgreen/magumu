# 旧产品数据迁移

本文描述 2026 年的显式迁移入口。产品可执行文件为 `magumu`，
邻接的绘图进程为 `magumu-diagram-worker`。源码仓库目录保持原位置

新配置、状态、缓存使用 `magumu`，项目文件使用 `.magumu/`。
旧目录 `next-agents` 与 `.next-agents/` 的原件始终保留。
启动时发现默认路径将跳过旧配置或历史，会提示迁移并终止启动

## 预览和执行

先关闭使用旧状态目录的应用，再运行：

```sh
magumu migrate --dry-run
magumu migrate --dry-run --project /绝对路径/项目
magumu migrate --apply --project /绝对路径/项目
```

省略 `--apply` 等同预览。预览列出平台标准配置、状态、缓存中现存的旧目录；
`--project` 明确附加一个项目的 `.next-agents/`。
预览只核验文件清单，目录、配置、锁和历史保持原样

每个目录独立提交，依次执行：

1. 检查目标尚未存在及目录边界
2. 取得迁移锁、既有 Journal/诊断旁路锁和 SQLite 写事务
3. 在目标父目录创建私有 `magumu-backup-*`，保存完整原件和 SHA-256 清单
4. 从备份生成暂存目录，逐文件核对内容
5. 只转换 `config.json` 的已删除格式字段，运行正式来源校验
6. 校验业务 Journal 完整行与 SQLite `quick_check`，再次确认原件一致
7. 通过同一文件系统内的重命名发布目标目录，并打印备份路径

已有目标会明确报错，迁移不会合并或覆盖它。某目录失败时原件保留，
已创建备份保留，先前成功目录保持已发布状态。
目录锁及数据库写事务在结果返回时释放

## 转换边界

`config.json` 移除根 `version` 和 Provider 的 `adapter_version`；
`urn:next-agents:` 编辑器身份转换为 `urn:magumu:`。
其余字段仍经过当前严格 Schema 和正式来源加载器校验。
相对文件路径以复制后的配置目录解析；外部绝对路径保留原值

Journal、模型原文、工具结果、SQLite 行及技能正文逐字节保留。
Journal 的未完成末尾也保留，后续正常 Journal 恢复仍采用原有撕裂行规则。
迁移不会读取 Pi 私有配置、修改项目信任、访问网络或调用模型

软链接、FIFO、设备及其他特殊文件会明确拒绝；先由用户整理来源再重试。
迁移采用合作式文件锁和发布前内容复核，适用于已关闭旧应用的数据目录。
请确认目标磁盘能够容纳一份备份和一份新目录，备份由用户明确决定保留期限

独立旧 Journal 仍可通过 `magumu --journal /旧路径/会话.jsonl` 明确打开。
自动迁移和自动删除原数据均未启用。配置、路径及环境变量参见
[配置与项目指令](CONFIGURATION.md)

## 协议和名称

私有 Rust 包使用 `magumu_agent`、`magumu_tui`、`magumu_knowledge`、
`magumu_diagram_worker` 与 `magumu_tool_presenter`。
应用环境变量以 `MAGUMU_` 开头，例如 `MAGUMU_CONFIG`、`MAGUMU_LOG`、
`MAGUMU_DIAGRAM_WORKER`。旧环境变量没有静默别名

`composition_*`、`core`、接口 namespace、稳定 C ABI 符号及
`NEXT-DIAGRAM/1` 绘图管道前缀继续保持其协议职责名称
