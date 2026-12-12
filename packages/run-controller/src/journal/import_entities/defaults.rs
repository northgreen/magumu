//! 缺省旧字段的小型标量及必需身份检查。
use super::{Frame, Result, Route, Router, io, routes};
use magumu_session_api::RecoveryState;

impl Router<'_, '_> {
    pub(super) fn defaults(&mut self, frame: &Frame) -> Result<()> {
        match &frame.route {
            Route::Root => self.root_defaults(frame.seen),
            Route::Session(owner) => {
                require(frame.seen, 0x1f, "missing required Session field")?;
                if absent(frame.seen, 5) {
                    self.recovery_defaults(owner, 0)?;
                }
                Ok(())
            }
            Route::Recovery(owner) => {
                // 仅整个 recovery 缺席时使用 RecoveryState::default。
                // 显式对象内的来源账本及计数沿用 serde 必需声明。
                require(frame.seen, 0x3cfc, "missing required recovery field")?;
                self.recovery_defaults(owner, frame.seen)
            }
            Route::Run(owner) => self.run_defaults(owner, frame.seen),
            Route::Materialized(owner) => {
                let required = ((1 << 23) - 1) & !(1 << 7);
                require(frame.seen, required, "missing materialized field")?;
                if absent(frame.seen, 7) {
                    self.sink.put(
                        "materialized",
                        owner,
                        "selection_digest",
                        &0u64,
                    )?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn root_defaults(&mut self, seen: u64) -> Result<()> {
        let required = ((1 << routes::ROOT.len()) - 1) & !0xf;
        require(seen, required, "missing required Snapshot field")?;
        let value = crate::Snapshot::default();
        macro_rules! field {
            ($index:expr, $name:ident) => {
                if absent(seen, $index) {
                    self.sink.put(
                        "snapshot",
                        "",
                        stringify!($name),
                        &value.$name,
                    )?;
                }
            };
        }
        field!(0, thinking);
        field!(1, approval);
        field!(2, default_model);
        field!(3, default_model_source);
        Ok(())
    }

    fn recovery_defaults(&mut self, owner: &str, seen: u64) -> Result<()> {
        let value = RecoveryState::default();
        macro_rules! field {
            ($index:expr, $name:ident) => {
                if absent(seen, $index) {
                    self.sink.put(
                        "recovery",
                        owner,
                        stringify!($name),
                        &value.$name,
                    )?;
                }
            };
        }
        field!(0, tool_selection);
        field!(1, materialization_epoch);
        field!(2, project);
        field!(3, next_message);
        field!(4, next_operation);
        field!(5, revision);
        field!(6, stats);
        field!(7, historian_generation);
        if absent(seen, routes::RECOVERY.len() - 1) {
            self.sink.put("recovery", owner, "materialized", &false)?;
        }
        Ok(())
    }

    fn run_defaults(&mut self, owner: &str, seen: u64) -> Result<()> {
        let required = 0xff | (1 << 9) | (1 << 12);
        require(seen, required, "missing required Run field")?;
        if absent(seen, 8) {
            self.sink.put("run", owner, "error", &Option::<()>::None)?;
        }
        if absent(seen, 10) {
            self.sink.put("run", owner, "input_tokens", &0u64)?;
        }
        if absent(seen, 11) {
            self.sink.put("run", owner, "output_tokens", &0u64)?;
        }
        Ok(())
    }
}

fn absent(seen: u64, index: usize) -> bool {
    seen & (1 << index) == 0
}

fn require(seen: u64, required: u64, reason: &str) -> Result<()> {
    if seen & required != required {
        return Err(io(reason));
    }
    Ok(())
}
