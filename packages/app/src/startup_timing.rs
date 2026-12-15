//! 信任选择完成后的单调时钟；诊断初始化前只保留阶段名和耗时。
use std::{cell::Cell, cell::RefCell, time::Instant};

/// 启动阶段沿同一信任确认边界计时，诊断就绪后回填此前记录。
pub(crate) struct StartupTiming {
    confirmed: Instant,
    previous_ms: Cell<u64>,
    pending: RefCell<Vec<Stage>>,
    diagnostics_ready: Cell<bool>,
}

struct Stage {
    name: &'static str,
    elapsed_ms: u64,
    duration_ms: u64,
}

impl StartupTiming {
    pub(crate) fn new() -> Self {
        Self {
            confirmed: Instant::now(),
            previous_ms: Cell::new(0),
            pending: RefCell::new(Vec::new()),
            diagnostics_ready: Cell::new(false),
        }
    }

    /// 每项记录相邻检查点耗时及相对信任确认的累计耗时。
    pub(crate) fn record(&self, name: &'static str) {
        let elapsed_ms = self.confirmed.elapsed().as_millis() as u64;
        let previous_ms = self.previous_ms.replace(elapsed_ms);
        let stage = Stage {
            name,
            elapsed_ms,
            duration_ms: elapsed_ms - previous_ms,
        };
        if self.diagnostics_ready.get() {
            emit(stage);
        } else {
            self.pending.borrow_mut().push(stage);
        }
    }

    /// 日志仍在信任和配置检查之后创建，早期计时通过数值回填。
    pub(crate) fn diagnostics_ready(&self) {
        self.diagnostics_ready.set(true);
        for stage in self.pending.borrow_mut().drain(..) {
            emit(stage);
        }
    }
}

fn emit(stage: Stage) {
    tracing::debug!(
        event = "app_startup_stage",
        stage = stage.name,
        elapsed_ms = stage.elapsed_ms,
        duration_ms = stage.duration_ms,
        "信任确认后的启动阶段完成"
    );
}

/// Report the actual core graph at the product entry boundary.
pub(super) async fn record_assembly(
    application: &composition_host::Application,
    frontend: &'static str,
) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let Ok(graph) = application.status().await else {
        return;
    };
    let application_id = application.instance_id();
    tracing::debug!(
        event = "app_entry_assembly",
        frontend,
        application_id,
        components = graph.fibers.len(),
        "产品入口使用的组件图"
    );
    for component in graph.fibers {
        tracing::debug!(
            event = "app_entry_component",
            frontend,
            application_id,
            component = ?component.id,
            parent = ?component.parent,
            name = component.name,
            state = ?component.state,
            provided = ?component.provided,
            dependencies = ?component.dependencies,
            "组件实例及已绑定依赖"
        );
    }
}
