//! 物化的同步预算与模型服务的校准计数在冻结边界汇合。
use super::*;
use crate::context::MaterializedProjection;

pub(super) async fn project(
    application: &Application,
    input: Projection,
) -> Result<Projected> {
    let budget = input.builder.budget()?;
    let mut projected = match materialize(&input.builder, &input, &DemoModel) {
        Ok(projected) => projected,
        Err(Error::ContextBudgetExceeded) => {
            // 公式超限仍给校准值一次准入机会；资源字节上限由原边界保留。
            let provisional = ContextBuilder {
                limit: usize::MAX / 2,
                ..input.builder.clone()
            };
            materialize(&provisional, &input, &DemoModel)?
        }
        Err(error) => return Err(error),
    };
    let mut tokens = measure(application, &input, &projected.messages).await?;
    // 校准偏低时同样重做软预算投影，避免公式提前裁剪可用正文。
    if tokens != projected.tokens || projected.materialization.budget != budget
    {
        let sizing = Sizing {
            factor: tokens as f64 / projected.tokens.max(1) as f64,
        };
        projected = materialize(&input.builder, &input, &sizing)?;
        tokens = measure(application, &input, &projected.messages).await?;
    }
    if tokens > budget {
        return Err(Error::ContextBudgetExceeded);
    }
    Ok(Projected {
        instructions: Some(input.system.inventory()),
        materialization: Some(projected.materialization),
        messages: projected.messages,
        tokens,
    })
}
fn materialize(
    builder: &ContextBuilder,
    input: &Projection,
    model: &dyn Model,
) -> Result<MaterializedProjection> {
    builder.materialize_frozen(
        &input.session,
        &input.system.assemble(),
        &input.system.render_runtime(&input.live),
        &input.tools,
        model,
        &input.model,
    )
}
async fn measure(
    application: &Application,
    input: &Projection,
    messages: &[Message],
) -> Result<usize> {
    crate::components::model::count(
        application,
        &input.model,
        TokenInput::Request {
            messages: messages.to_vec(),
            tools: input.tools.clone(),
        },
    )
    .await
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
