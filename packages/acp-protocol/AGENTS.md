# ACP 固定声明

`magumu_acp_protocol` 只声明拥有型 DTO、`agent.acp/v4` 和 `acp_transport/v1` 调用表。
`serve` 接收 `module_coordinator_session/v4`，使用命令、轮次投影和持久确认契约；
此内部接口主版本与官方ACP稳定v1传输独立。
既不依赖官方ACP SDK，也不读取配置、磁盘、进程或网络，亦不创建业务运行时。
Protocol和ByteTransport只把宿主/模块的本地实现委托到同一生成接口

字节交换使用composition_compat::Bytes，以稳定Bytes形状跨ABI传递。
不要把传输字节改成Vec<u8>整数List；大帧会产生大量逐字节值和编码开销。
Packet的eof独立表达结束，空bytes只表示本次有界等待没有数据。
已知对象保留ServiceRef及完整契约，禁止用JSON替代Coordinator/Observer DTO
