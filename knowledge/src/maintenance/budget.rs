use super::*;
use rusqlite::{TransactionBehavior, params};

impl MaintenanceRunner {
    /// 发起前做保守预留，取消、未知usage和崩溃都不退款，避免跨进程超卖
    pub(super) fn reserve(&self) -> Result<(u64, u64)> {
        let tokens = self.config.max_request_tokens;
        let money = reserve_money(&self.config)?;
        let window = self.clock.now_ms() / self.config.window_ms;
        let mut db = self.store.db.borrow_mut();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT OR IGNORE INTO spending VALUES(?1,0,0)", [window])?;
        let (used_tokens, used_money): (u64, u64) = tx.query_row(
            "SELECT tokens,money FROM spending WHERE window=?1",
            [window],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let total_tokens = used_tokens.checked_add(tokens).ok_or(Error::Budget)?;
        let total_money = used_money.checked_add(money).ok_or(Error::Budget)?;
        if total_tokens > self.config.window_tokens
            || total_money > i64::MAX as u64
            || self
                .config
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
