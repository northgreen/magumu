# 仓库检查脚本

`check_line_length.py`只读扫描Git列出的已跟踪文件及未忽略的新文件，默认上限80个Unicode字符
LF/CRLF不计入长度；Tab按一个字符，不计算终端显示列宽
跳过符号链接、含NUL的二进制和非UTF-8文件，在JSON中注明原因
不跟随仓库外目标，也不输出源码正文

运行`python3 scripts/check_line_length.py`查看逐文件摘要
`--details`显示每个超长行的行号和字符数；`--json`输出完整机器报告
`--limit N`调整阈值；`--check`在存在超长行时返回1，扫描错误返回2
脚本不修改文件，也不将当前仓库扫描结果固化为源码中的豁免名单

验证：`python3 -m unittest discover -s scripts -p 'test_check_line_length.py'`
保持标准库依赖，覆盖字符边界、Unicode/CRLF、二进制及Git忽略规则

## 性能基线

`performance_baseline.py` 和同名模块目录拥有严格 JSON 解析、前后校准、五轮基线、三轮候选比较及有界子进程回收。参考包独立位于 `packages/perf-meter/`，默认比较只报告 learn 结果。`performance_scenarios.py` 复用真实 PTY/SSE 夹具；`performance_native.py` 执行预先构建的 Rust 测试映像，Rust 侧接入限于现有生产路径测试。

`performance_suite.py` 与 `performance_suite/` 拥有冻结 `build`、业务 `produce`、校准 `collect`、五轮 `establish` 和三轮 `compare`。`scenes.json` 固定十项：render、storage_body_pages、tui、storage、host、runtime、context、tools、syntax、pty。storage 两项采用 full 的 1k/10k/100k 规模，runtime 固定 full 的 1/2/8 Agent。正式基准建议 release 构建完成后隔离、串行采样；构建默认 dev，正式使用显式指定 profile。

```sh
python3 scripts/performance_suite.py build \
  --build-profile release --output /tmp/magumu-perf-build-20261212
python3 /tmp/magumu-perf-build-20261212/frozen/scripts/performance_suite.py produce \
  --manifest /tmp/magumu-perf-build-20261212/manifest.json \
  --scene host --samples 100 \
  --output /tmp/magumu-perf-host-20261212/business.json
python3 /tmp/magumu-perf-build-20261212/frozen/scripts/performance_suite.py collect \
  --manifest /tmp/magumu-perf-build-20261212/manifest.json \
  --meter /tmp/magumu-perf-build-20261212/frozen/meter/perf-meter \
  --combined --rounds 5 --samples 100 \
  --profile cpu-single --threads 1 --meter-pin physical \
  --meter-batch-ms 1000 --meter-warmup-ms 500 --meter-timeout 600 \
  --output /tmp/magumu-perf-five-20261212
python3 /tmp/magumu-perf-build-20261212/frozen/scripts/performance_suite.py establish \
  --collection /tmp/magumu-perf-five-20261212/collection.json \
  --output /tmp/magumu-perf-baseline-20261212
```

候选使用自身冻结构建，以相同配置 `collect --rounds 3` 到新目录，再执行：

```sh
python3 /tmp/magumu-perf-candidate-build-20261212/frozen/scripts/performance_suite.py compare \
  --baseline /tmp/magumu-perf-baseline-20261212/suite-baseline.json \
  --collection /tmp/magumu-perf-three-20261212/collection.json \
  --output /tmp/magumu-perf-comparison-20261212
```

- 构建阶段从 Cargo JSON 回执定位测试映像，并用 `--list` 检查精确 filter；冻结应用、相邻 diagram worker、测试映像、完整计量器目录、脚本、PTY 夹具及注册表。源码 HEAD/tree、逐文件摘要与差异一起保存，构建前后核对一致性。
- Python 身份绑定解析后的解释器绝对路径、SHA-256 和实际 `sys.version`；执行时三项一致，采集器与 producer 均使用该路径。每轮前后校验冻结产物摘要，基线与候选保持相同参考计量器和 Python 身份。
- `produce` 默认执行全部场景，`--scene` 选择单项。`collect` 默认逐场景前后校准；`--combined` 要求十项完整执行，每轮共享前后参考，记录 `calibration_scope=suite-round` 和 `suite-shared-calibration-v1`。汇总指标及原始序列使用 `场景ID::名称`，逐项保留身份、时钟与证据。
- 五轮与三轮具有独立 `collection_id` 和证据路径；建立及比较重新读取 `provenance` 引用的原始文件，核对 SHA-256、完整场景覆盖和汇总。子集 `collect --scene` 保持 incomplete，combined 与逐场景结果分别建立基线。
- 时间序列使用 `raw_samples_ns`；v2 资源序列使用 `raw_samples` 的 `{unit, values}`，unit 为 bytes/count，`reference_unit=null`。metric 绑定原始序列、样本数、统计量和分辨率。`direction` 支持 lower/higher/exact/informational，默认 lower；零基线使用绝对差及单位分辨率，资源量按自身量纲比较。
- suite 的 `--profile cpu-single` 对应底层 `collect --meter-profile cpu-single`，要求 `--threads 1 --meter-pin physical`。参考按线程 CPU 时间测量，业务墙钟保持主判。suite 的 `--meter-batch-ms`、`--meter-warmup-ms` 传递原生计量器 `--batch-ms`、`--warmup-ms`，分别接受 100..1000、500..1000 整数毫秒，仅用于 cpu-single；显式设置后使用 `cpu-single-configured-v1` 身份。参数改变后重新采集完整分布，5% MAD、前后漂移及 reference_shift 阈值固定。
- 输出根使用新路径，保存冻结清单、原始参考、业务 JSON、stdout/stderr、失败尝试与 `collection.json`。combined 保存 `evidence/<场景>/business.json` 和日志，PTY 终端、SQLite、SSE 证据一起保留。超时与取消回收拥有型进程组，已有证据继续保存。suite 每 15 秒向 stderr 输出等待和日志路径，stdout 保持机器 JSON。
- 清理仅回收可再生构建和临时会话；main 关联的外部 `/tmp` 报告继续保留。长期基线选择持久外部目录，连同冻结产物及绝对路径引用一起维护。

截至 2026-12-12，正式有效的五轮基线与三轮候选尚未建立。命令和参数以当前 CLI 为准，采样有效性以实际产物判定。完整场景与候选命令见 [PERFORMANCE_SCENARIOS.org](../doc/dev/PERFORMANCE_SCENARIOS.org)，单位与比较协议见 [PERFORMANCE_BASELINE.org](../doc/dev/PERFORMANCE_BASELINE.org)。

脚本验证命令：`python3 -m unittest discover -s scripts -p 'test_performance*.py'`。
