# OAuth边缘

官方`rmcp 3.12.0`的AuthorizationManager和AuthorizationSession负责
元数据、PKCE S256、state、issuer、授权码及refresh。MCP只提供宿主边缘，
没有额外OAuth协议解析器或浏览器进程

`oauth::Pending::begin`绑定127.0.0.1随机端口，授权URL只返回可信用户。
`finish`等待120秒，检查GET、精确Host、callback路径、重复查询参数和state，
再交SDK验证issuer和兑换授权码。取消会丢弃listener、state与在途HTTP future

元数据必须来自实际发现，授权端点和token端点仅接受HTTPS或回环HTTP。
显式Network端口对所有OAuth请求重新应用地址策略，禁止userinfo、query、
fragment和重定向；OAuth响应体上限1MiB

FileStore按服务器身份及端点域摘要隔离，专用目录0700、文件0600。
拒绝宽权限目录和符号链接文件，原子替换后sync文件与目录。
刷新受文件锁和本授权能力的token_gate共同串行化，锁覆盖读取、兑换与保存。
登出先取消新token取得，再等待相同锁并删除持久token，迟到refresh无法恢复它

`oauth::transport::Transport`在每个真实POST/GET/DELETE发送之前取得有效token，
调用官方SDK的HTTP client一次。禁止采用AuthClient默认401后refresh并重放
原请求的行为；401直接交回上层，工具副作用保持一次发送

当前FileStore在Unix执行0600/0700门禁，其他平台明确拒绝本地token存储。
代码和refresh token从未进入日志；测试对端只保存事件名和校验布尔结果
