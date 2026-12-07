use crate::{Failure, RetryPolicy};

/// 返回重试等待毫秒数；`attempt` 为当前失败尝试的序号，从 1 开始。
/// 优先采用服务端建议值，否则执行指数退避并加入时钟抖动；结果受最大延迟截断。
pub fn delay(error: &Failure, policy: &RetryPolicy, attempt: u64) -> u64 {
    if let Failure::ModelHttp {
        retry_after_ms: Some(delay),
        ..
    } = error
    {
        return (*delay).min(policy.max_delay_ms);
    }
    let base = policy
        .initial_delay_ms
        .saturating_mul(1u64 << attempt.saturating_sub(1).min(16))
        .min(policy.max_delay_ms);
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64
        % (base / 4 + 1);
    base.saturating_add(jitter).min(policy.max_delay_ms)
}
