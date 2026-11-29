# VCS 动态入口

本包仅将 `magumu_vcs_provider::ProcessProvider` 导出为稳定 C ABI 模块。
仓库操作、锁与回收策略定义在提供者包，接口定义在 agent 包。
禁止在薄入口复制业务分派或创建额外 Application。
