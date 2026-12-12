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

`performance_baseline.py` 和同名模块目录拥有严格 JSON 解析、前后校准、
五轮基线、三轮候选比较及有界子进程回收。参考包独立位于
`packages/perf-meter/`，原生构建放在采样之外，默认比较只报告 learn 结果。
`performance_scenarios.py` 复用真实 PTY/SSE 夹具，验证完整草稿及目标身份；
`performance_native.py` 运行预先构建的受管业务热点测试映像。
采样结果保留原始数组、样本数、时钟和观测精度，统计值由入口重新校验。
验证：`python3 -m unittest discover -s scripts -p 'test_performance*.py'`。
