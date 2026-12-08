# ResourceBudget 资源组件

`config.rs`拥有严格的正整数资源单位与扫描界限，`ledger.rs`拥有唯一预留账本，`sensor.rs`读取实际文件系统及进程事实，`service.rs`通过生成接口导出私有管理入口和单 Run 能力

- 普通组件禁止依赖`agent.resource_budget/v1`；宿主可签发仅绑定实际 Run 的`agent.resource_scope/v1`，该对象没有任意主体选择参数
- 模型身份来自已授权的`ToolContext`，Run 默认预留在首次模型请求前建立，退出等待监控停止后释放；释放额度与释放物理占用是两个事实
- `request`采用绝对额度，重复调用保持同一预留；超过默认额度须经`resource.extend`的 Manage 人工审批通道，固定全局/单申请上限始终适用
- 磁盘总量包含基线，新增量只能在完整基线存在时计算；partial与stale必须保留，缺能力用None表示
- 文件扫描在blocking池中执行，单应用串行扫描，同根共享缓存；使用symlink_metadata，跳过特殊文件，Unix硬链接按设备号/inode去重
- Linux宿主RSS/CPU来自proc，内置process.exec使用真实spawn登记PID和出生时间，再采样可归属子树；空登记和平台缺少能力保持None，禁止分摊宿主用量伪造agent精确内存
- 提醒进入既有通知队列，模型轮次开始前追加普通user数据；system前缀及在途模型请求保持冻结
- monitor.rs的任务句柄归ResourceBudget真实代次持有，初始化登记core逆操作；停止/退役会取消并等待已接受扫描排空。观察端故障使代次保持Faulted并保留预留与物理责任，健康退役通过真实端点归零验收
- 申请、扩容、释放和告警事实进入Snapshot.resources并等待Journal检查点；恢复保留实际观测并将中断Run预留释放、观测标记stale，绝不重放工具
- 大树使用跨采样目录游标，单批最多打开256层目录；完整基线缺失时新增量为空，禁止将部分扫描当作零新增
- shared_roots只接受可信配置中的绝对根，global_disk统一规范全部工作区与共享根，用同一游标和inode集合跨根去重。重叠根合并后只有一个全局扫描缓存；分批刷新保留上一完整总量并标partial

验证使用临时目录、小文件及本地回环HTTP，所有编译与PTY必须持有`/tmp/magumu-b1-build.lock`，唯一target为主工作区target

模型工具的CPU秒、核心当量、并发与内存目标使用Allocation整数单位，省略沿用当前值；实际观测独立保存，所有目标受可信配置上限约束。TUI只按Snapshot.resources的告警revision更新通知行，不订阅裸监测状态

针对资源边界运行库测试及resource_model、resource_admission、auto_approval_queue、component_shutdown；真实终端入口为packages/app/tests/pty_resources.py，MAGUMU_RESOURCE_SCAN=1启用2000项小文件分批扫描与VT按键测量。packages/app/tests/resource_jsonls.mjs使用真实CLI Schema验收中文悬浮、补全与拒绝路径；MAGUMU_JSONLS_ROOT可借用已有编辑器测试依赖，无需创建node_modules软链接
