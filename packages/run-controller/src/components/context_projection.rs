//! 物化的同步预算与模型服务的校准计数在冻结边界汇合。
use super::*;
use crate::context::MaterializedProjection;

/// 与完整投影共用计算池和受管计数服务；输入始终保留绝对来源坐标。
pub(super) async fn project_window(
    application: &Application,
    input: WindowProjection,
) -> Result<Projected> {
    if input.cold_fold.is_some() {
        return project_calibrated(application, input).await;
    }
    let budget = input.builder.budget()?;
    let bytes = input.compute_payload_bytes()?;
    let compute = application.compute();
    let (input, mut projected) = compute
        .run(bytes, move || {
            let mut projected = materialize_window(&input, &DemoModel)?;
            if let Some(domain) = &input.replay_domain {
                crate::model_selection::failover::discard_foreign_replay(
                    &mut projected.messages,
                    domain,
                );
            }
            Ok::<_, Error>((input, projected))
        })
        .await
        .map_err(crate::compute_error::map)??;
    let counting = TokenInput::Request {
        messages: projected.messages.clone(),
        tools: input.tools.clone(),
    };
    let tokens = measure(application, &input.model, counting).await?;
    if tokens > budget {
        return Err(Error::ContextBudgetExceeded);
    }
    projected.tokens = tokens;
    Ok(Projected {
        instructions: Some(input.system.inventory()),
        materialization: Some(projected.materialization),
        messages: projected.messages,
        tokens,
    })
}

fn materialize_window(
    input: &WindowProjection,
    model: &dyn Model,
) -> Result<MaterializedProjection> {
    let segments = input.work.borrowed_segments();
    let covers = input.work.borrowed_covers();
    crate::context::prepare_source_window(
        magumu_context::PrepareWindowInput {
            window: input.work.borrowed(&segments, &covers),
            builder: &input.builder,
            system: &input.system,
            live: &input.live,
            tools: &input.tools,
            model: &input.model,
        },
        model,
    )
}

pub(super) async fn project(
    application: &Application,
    input: Projection,
) -> Result<Projected> {
    project_calibrated(application, input).await
}

async fn project_calibrated<T: FoldInput>(
    application: &Application,
    input: T,
) -> Result<Projected> {
    let budget = input.builder().budget()?;
    let bytes = crate::compute_payload::capacity(&input);
    let compute = application.compute();
    let (mut stage, counting) = compute
        .run(bytes, move || initial_projection(input))
        .await
        .map_err(crate::compute_error::map)??;
    let mut tokens =
        measure(application, stage.input.model(), counting).await?;
    // 校准偏低时同样重做软预算投影，避免公式提前裁剪可用正文。
    if tokens != stage.projected.tokens
        || stage.projected.materialization.budget != budget
    {
        let sizing = Sizing {
            factor: tokens as f64 / stage.projected.tokens.max(1) as f64,
        };
        // 原候选的析构同样归计算任务，避免在主域释放长正文。
        let (revised, counting) = compute
            .run(stage.payload_bytes()?, move || stage.reproject(sizing))
            .await
            .map_err(crate::compute_error::map)??;
        stage = revised;
        tokens = measure(application, stage.input.model(), counting).await?;
    }
    compute
        .run(stage.payload_bytes()?, move || stage.finish(tokens, budget))
        .await
        .map_err(crate::compute_error::map)?
}

fn initial_projection<T: FoldInput>(
    input: T,
) -> Result<(Stage<T>, TokenInput)> {
    let projected = match input.materialize(input.builder(), &DemoModel) {
        Ok(projected) => projected,
        Err(Error::ContextBudgetExceeded) => {
            // 公式超限仍给校准值一次准入机会；资源字节上限由原边界保留。
            let provisional = ContextBuilder {
                limit: usize::MAX / 2,
                ..input.builder().clone()
            };
            input.materialize(&provisional, &DemoModel)?
        }
        Err(error) => return Err(error),
    };
    let stage = Stage { input, projected };
    let counting = stage.counting();
    Ok((stage, counting))
}

struct Stage<T> {
    input: T,
    projected: MaterializedProjection,
}
impl<T: FoldInput> Stage<T> {
    fn payload_bytes(&self) -> Result<usize> {
        Ok(
            crate::compute_payload::capacity(&self.input).saturating_add(
                crate::compute_payload::capacity(&self.projected.messages)
                    .saturating_add(crate::compute_payload::capacity(
                        &self.projected.materialization,
                    )),
            ),
        )
    }
    fn counting(&self) -> TokenInput {
        TokenInput::Request {
            messages: self.projected.messages.clone(),
            tools: self.input.tools().to_vec(),
        }
    }
    fn reproject(self, sizing: Sizing) -> Result<(Self, TokenInput)> {
        let Self { input, projected } = self;
        drop(projected);
        let projected = input.materialize(input.builder(), &sizing)?;
        let stage = Self { input, projected };
        let counting = stage.counting();
        Ok((stage, counting))
    }
    fn finish(self, tokens: usize, budget: usize) -> Result<Projected> {
        if tokens > budget {
            return Err(Error::ContextBudgetExceeded);
        }
        Ok(Projected {
            instructions: Some(self.input.system().inventory()),
            materialization: Some(self.projected.materialization),
            messages: self.projected.messages,
            tokens,
        })
    }
}
trait FoldInput: crate::compute_payload::Heap + Send + 'static {
    fn builder(&self) -> &ContextBuilder;
    fn model(&self) -> &str;
    fn tools(&self) -> &[ToolSpec];
    fn system(&self) -> &PromptInstructions;
    fn materialize(
        &self,
        builder: &ContextBuilder,
        model: &dyn Model,
    ) -> Result<MaterializedProjection>;
}

macro_rules! fold_input_fields {
    () => {
        fn builder(&self) -> &ContextBuilder {
            &self.builder
        }
        fn model(&self) -> &str {
            &self.model
        }
        fn tools(&self) -> &[ToolSpec] {
            &self.tools
        }
        fn system(&self) -> &PromptInstructions {
            &self.system
        }
    };
}

impl FoldInput for Projection {
    fold_input_fields!();
    fn materialize(
        &self,
        builder: &ContextBuilder,
        model: &dyn Model,
    ) -> Result<MaterializedProjection> {
        builder.materialize_frozen(
            &self.session,
            &self.system.assemble(),
            &self.system.render_runtime(&self.live),
            &self.tools,
            model,
            &self.model,
        )
    }
}

impl FoldInput for WindowProjection {
    fold_input_fields!();
    fn materialize(
        &self,
        builder: &ContextBuilder,
        model: &dyn Model,
    ) -> Result<MaterializedProjection> {
        materialize_cold(builder, self, model)
    }
}

pub(crate) fn materialize_cold(
    builder: &ContextBuilder,
    input: &WindowProjection,
    model: &dyn Model,
) -> Result<MaterializedProjection> {
    use magumu_context::{FrozenFoldRequest, FrozenFoldSource};
    let work = &input.work;
    let ([cover], Some(fold)) = (&work.valid_covers[..], &input.cold_fold)
    else {
        return Err(Error::Recovery(RecoveryError::MissingSource));
    };
    let live = input.system.render_runtime(&input.live);
    let sources = work
        .segments
        .iter()
        .flat_map(|segment| segment.sources.iter().zip(&segment.messages));
    let selected = fold.summary.project(
        work.session,
        &work.recovery,
        &input.system.assemble(),
        &live,
        &input.tools,
        sources,
    );
    let selection_digest =
        magumu_context::json_fingerprint(&work.recovery.tool_selection)?;
    Ok(FrozenFoldRequest {
        source: FrozenFoldSource {
            project: &work.project,
            previous_epoch: work.epoch,
            source_count: work.absolute_total,
            source_digest: cover.source_digest,
            visibility_digest: cover.visibility_digest,
            summaries_digest: cover.summaries_digest,
            summaries_count: fold.summaries_count,
            compartments_count: fold.compartments_count,
            selection_digest,
        },
        live: &live,
        tools: &input.tools,
        model: &crate::context::BorrowedModel(model),
        model_name: &input.model,
        now: now_ms(),
        reason: fold.reason,
    }
    .fold(builder, &selected)?)
}
async fn measure(
    application: &Application,
    model: &str,
    counting: TokenInput,
) -> Result<usize> {
    crate::components::model::count(application, model, counting).await
}
/// 仅持有本次 core 查询比例；最终计数再次经原服务及作用域校验。
struct Sizing {
    factor: f64,
}
impl Model for Sizing {
    fn tokens(&self, text: &str) -> usize {
        (DemoModel.tokens(text) as f64 * self.factor).ceil() as usize
    }
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        Ok(
            (DemoModel.input_tokens(messages, tools)? as f64 * self.factor)
                .ceil() as usize,
        )
    }
    fn generate(
        &self,
        _: ModelRequest,
        _: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async {
            Err(Error::Protocol("计数模型只支持投影".into()))
        })
    }
}
