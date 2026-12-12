# 独立参考计量包

本目录拥有 Linux x86-64 的 C17 O0 测量框架、System V ABI 汇编内核、
负载清单、构建指纹、CLI 与自身校验。它独立于 Cargo 工作区及应用运行依赖。
用户构建和结果解释见 `README.org`；协议见根 `doc/dev/PERFORMANCE_BASELINE.org`。

## 修改规则

- 内核指令、初值、轮数、数据类型、工作集和单位成员随负载身份冻结
- 变更参考负载必须同步 manifest、kernel revision、正确性向量和反汇编自测
- 小工作集内部扫描轮数属于标准工作量，`work_units`、`logical_bytes` 一起更新
- `raw_batch_ns` 是批次总时间，`raw_ns` 是除以批次重复数后的标准工作时间
- 基础单位采用必需 SSE2 路径；AVX2 等可选诊断独立保存
- 失败样本保持明确状态，缺项与不可用能力分别表达，正确性失败禁止生成单位
- 计量产物保持 experimental，冻结前完成正确性、反汇编、实测和取消验收
- 框架 O0、无 LTO/fast-math/PGO；编译环境优化参数由包构建规则隔离
- 数据分配和线程创建位于计时之外，工作与自身协议中的协作成本计入耗时
- 进程内数据预算 quick 64MiB、extended 256MiB；线程受已知配额约束
- 临时构建与采样放在工作树之外，使用完回收本任务产物

## 验证

```sh
make -C packages/perf-meter OUT=/tmp/perf-meter-build
make -C packages/perf-meter OUT=/tmp/perf-meter-build check
/tmp/perf-meter-build/perf-meter verify --threads 2
/tmp/perf-meter-build/perf-meter measure --threads 2 \
  --output /tmp/perf-reference.json
```

构建可以与轻量源码检查并行，性能采样必须串行执行且记录机器负载。
运行期等待与恢复间隔写入 stderr，stdout 保持单个严格 JSON 结果。
项目采集、统计与回退规则由 `scripts/performance_baseline/` 拥有，
真实业务 producer 位于 `scripts/performance_scenarios.py`、
`scripts/performance_native.py` 及 `packages/tui/tests/performance_baseline*`。
