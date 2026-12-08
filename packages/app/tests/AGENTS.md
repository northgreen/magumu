# 应用验收

真实 PTY 使用 Python 3.11 以上版本与 pyte，配置、历史和凭据放在
各自的临时目录。固定安装通过 `MAGUMU_BIN` 指定，业务断言与真实
终端输出、Journal 和 HTTP 请求逐项对应。

`pty_components.py` 在固定宿主运行后编译临时组件。临时组件继承根
`Cargo.lock`，完整元数据解析后核对名称、版本、来源和校验和，
只允许加入临时顶层包，实际构建使用 `--offline --locked`。
等待元数据解析与构建期间继续驱动终端，构建前后核对宿主摘要。

性能使用完整的冻结安装；编译与采样分时，原始失败和污染样本独立
保存。启动保持两次预热加八次正式测量，其他交互保持至少三十个样本。
性能入口和对应观察器自测随行为修改验收。

`ui_tool_loop_compare.py` 使用同一合成seed比较冻结二进制：连续执行
12次真实本地`process.exec`，逐项核对调用ID、回执和隔离执行标记，
随后完整流式输出长Markdown、列表和代码。默认顺序运行持久化与
`--memory`。单字符回显与稳定源行滚动分别采样；准备、清理及锚点失效
单独记录。采样结束后回到对话底部，以真实VT中唯一正文尾标记确认渲染。

```sh
python3 packages/app/tests/ui_tool_loop_compare.py \
  --binary /absolute/path/to/frozen-magumu \
  --output /tmp/magumu-ui-baseline
python3 packages/app/tests/ui_tool_loop_compare.py \
  --binary /absolute/path/to/optimized-magumu \
  --output /tmp/magumu-ui-optimized \
  --workload /tmp/magumu-ui-baseline/workload.json
```

输出目录必须为新路径，复测保持`workload.json`和测量探针一致。
`manifest.json`保存seed、负载与二进制摘要；`results.json`保存分阶段
P50/P95/max、原始时间戳、真实执行计数和尾标记可见证据。
`preparation.json`保存正式样本之外的动作，锚点失效不进入分位数。
脚本只调用回环Provider，执行文件和HOME/XDG均在各模式临时目录。
运行前显式冻结构建产物，编译与采样分时，诊断产物总量控制在250MiB内。
