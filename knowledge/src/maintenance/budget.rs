use super::*;
use rusqlite::{TransactionBehavior, params};

/// 费用指标不包含来源或知识正文，供可信宿主的状态视图使用。
#[derive(Clone, Debug, Default, ComponentValue)]
#[component_value(name = "knowledge.spending_status", version = 1)]
pub struct SpendingStatus {
    pub reserved_tokens: u64,
    pub reserved_money_micros: u64,
    pub recorded_input_tokens: u64,
    pub recorded_output_tokens: u64,
}
impl KnowledgeStore {
    pub fn record_semantic_usage(&self, model: &str, input_tokens: u64) -> Result<()> {
        if input_tokens > i64::MAX as u64 {
            return Err(Error::Budget);
        }
        self.db.borrow().execute(
            "INSERT INTO semantic_usage(model,input_tokens) VALUES(?1,?2)",
            params![model, input_tokens],
        )?;
        Ok(())
    }
    pub fn spending_status(&self, window_ms: u64, now_ms: u64) -> Result<SpendingStatus> {
        use rusqlite::OptionalExtension;
        if window_ms == 0 {
            return Err(Error::Invalid("空费用时间窗".into()));
        }
        let db = self.db.borrow();
        let (reserved_tokens, reserved_money_micros) = db
            .query_row(
                "SELECT tokens,money FROM spending WHERE window=?1",
                [now_ms / window_ms],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or((0, 0));
        let (recorded_input_tokens, recorded_output_tokens) = db.query_row(
            "SELECT coalesce(sum(input_tokens),0) + \
             (SELECT coalesce(sum(input_tokens),0) FROM semantic_usage),\
             coalesce(sum(output_tokens),0) FROM maintenance_usage",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(SpendingStatus {
            reserved_tokens,
            reserved_money_micros,
            recorded_input_tokens,
            recorded_output_tokens,
        })
    }
}

impl MaintenanceRunner {
    /// 发起前做保守预留，取消、未知usage和崩溃都不退款，避免跨进程超卖
    pub(super) fn reserve(&self) -> Result<(u64, u64)> {
        self.store.reserve_budget(&self.config, self.clock.now_ms())
    }
}
impl KnowledgeStore {
    /// 语义检索与维护复用同一持久化准入事务；必须在远端调用之前完成。
    pub fn reserve_budget(&self, config: &MaintenanceConfig, now_ms: u64) -> Result<(u64, u64)> {
        super::config::validate_config(config)?;
        let tokens = config.max_request_tokens;
        let money = reserve_money(config)?;
        let window = now_ms / config.window_ms;
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT OR IGNORE INTO spending VALUES(?1,0,0)", [window])?;
        let (used_tokens, used_money): (u64, u64) = tx.query_row(
            "SELECT tokens,money FROM spending WHERE window=?1",
            [window],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let total_tokens = used_tokens.checked_add(tokens).ok_or(Error::Budget)?;
        let total_money = used_money.checked_add(money).ok_or(Error::Budget)?;
        if total_tokens > config.window_tokens
            || total_money > i64::MAX as u64
            || config
                .window_money_micros
                .is_some_and(|limit| total_money > limit)
        {
            return Err(Error::Budget);
        }
        tx.execute(
            "UPDATE spending SET tokens=?2,money=?3 WHERE window=?1",
            params![window, total_tokens, total_money],
        )?;
        tx.commit()?;
        Ok((tokens, money))
    }
}
fn reserve_money(config: &MaintenanceConfig) -> Result<u64> {
    match config.price_per_million_micros {
        Some(price) => u64::try_from(
            (u128::from(config.max_request_tokens) * u128::from(price)).div_ceil(1_000_000),
        )
        .map_err(|_| Error::Budget),
        None if config.window_money_micros.is_some() => Err(Error::UnknownPrice),
        None => Ok(0),
    }
}
