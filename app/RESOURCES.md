# 资源申请与观测

资源组件提供`resource.request`、`resource.status`、`resource.extend`和`resource.release`四个工具。角色须显式包含对应工具名，扩容还需要角色的`manage`能力及既有批准流程。模型参数只接受额度，执行身份由宿主绑定

`resource.request`设置绝对新增磁盘额度，重复申请采用相同预留。超过默认额度请使用`resource.extend`申请人工确认。人工确认仍受单申请及全应用总预留硬上限约束。`resource.release`只释放预留，磁盘文件及占用事实仍然存在

## 严格配置

应用JSON根的`resources`对象允许以下字段，数值单位均明确且拒绝零、负数、小数、字符串及未知字段

| 字段 | 默认值 | 单位及含义 |
|---|---:|---|
| `shared_roots` | [] | 至多十六项绝对目录路径，由可信配置登记外置共享target |
| `task_disk_bytes` | 1073741824 | 字节，每任务默认新增磁盘预留 |
| `request_disk_max_bytes` | 4294967296 | 字节，单任务最大获准预留 |
| `global_disk_bytes` | 8589934592 | 字节，所有活动任务的总预留上限 |
| `workspace_total_bytes` | 107374182400 | 字节，工作区实际分配总量上限，含基线 |
| `filesystem_floor_bytes` | 10737418240 | 字节，文件系统可用空间保底 |
| `scan_max_entries` | 100000 | 项，单批最多访问项目，至多1000000 |
| `scan_max_duration_ms` | 100 | 毫秒，单批扫描预算，至多10000 |
| `scan_interval_ms` | 2000 | 毫秒，范围100至3600000 |
| `alert_cooldown_ms` | 30000 | 毫秒，告警重新触发冷却 |
| `recovery_percent` | 80 | 百分比，恢复滞回线，范围1至99 |
| `task_cpu_seconds` | 600 | 累计CPU秒目标 |
| `task_cpu_cores` | 2 | 核心当量目标 |
| `task_concurrency` | 4 | 并发目标 |
| `host_memory_bytes` | 4294967296 | 字节，应用常驻内存目标 |

额度必须满足默认申请≤单申请上限≤全局上限。配置由`ResourceSettings`导出Schema

## 观测含义

磁盘状态分别显示逻辑文件长度、实际分配字节、启动基线、共享工作区新增量及文件系统可用容量。稀疏文件按实际分配量计磁盘，逻辑长度仍可检视。Unix通过设备号和inode对硬链接去重。扫描只统计常规文件，符号链接及特殊文件跳过

`global_disk`统一统计全部工作区与`shared_roots`。规范根先去除重叠，所有根共用同一个inode集合，跨工作区硬链接及共享target只计一次。`global_baseline_bytes`与实际总量同时展示，旧缓存占用始终可见。根集合变化会明确使全局基线进入待完成状态；各工作区已有完整基线保持独立。分批刷新期间保留上一完整总量并标记partial，避免把尚未扫完的前缀误判成清理成功

`partial`表示达到扫描预算或读错误，`stale`表示采样已过时。完整基线缺失时新增量为空。任何空值均表示缺少事实，不能当作零

Linux报告应用进程实际RSS及累计CPU毫秒；应用进程由多个agent共享，其用量没有按agent均摊。内置process.exec通过真实spawn回执登记PID和出生时间，采样其当前进程树的RSS与CPU。退出时使用waitid的WNOWAIT在原Child回收前读取内核终态，completed_child_cpu_ms累计已回收进程及其已等待后代的CPU；连续短进程落在周期采样间隙也能记账。child_tree_cpu_ms合并已回收累计与当前存活子树，child_cpu_complete标明终态能力是否完整。空登记或其他平台缺少传感能力时子树用量为空；脱离原进程树且由外部回收的后代没有精确终态保证

宿主RSS和采样到的子树CPU达到配置目标也会触发资源提醒。核心当量及并发目标当前仅报告，操作系统执行限制尚未实施。任务申请、扩容、释放及告警观测进入Journal检查点；恢复保留观测事实，并将中断Run的预留释放、观测标记过期

达到新增磁盘阈值后，通知即时进入会话通知队列；模型在下一安全轮次收到普通数据提醒。在途HTTP和已发送的system规则保持冻结。该组件提供合作式提醒及预留准入，操作系统强制配额尚未启用，组件从未自动删除文件或强杀进程
