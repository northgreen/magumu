//! 拥有型请求转换借用共享计算预算，业务句柄始终留在原域。
use super::*;

pub(super) async fn prepare(
    compute: composition_host::compute::ComputePool,
    mut prepared: Prepared,
    run: crate::Id,
    turn: u64,
) -> Result<(
    Prepared,
    magumu_agent::model::Request,
    magumu_agent::model::Request,
    Vec<magumu_agent::model::ToolDefinition>,
    Vec<crate::ToolSpec>,
)> {
    let request = std::mem::replace(
        &mut prepared.request,
        crate::ModelRequest {
            audit: None,
            thinking: None,
            cache_key: None,
            messages: Vec::new(),
            tools: Vec::new(),
            output_limit: None,
        },
    );
    let (projected, (request, expected, definitions, actions)) =
        execute(compute, request, move |value| {
            // ContextBuilt 已确认原动作快照；此后记录、模型与绑定共用投影。
            let actions = std::mem::take(&mut value.tools);
            value.tools = magumu_tools_provider::object::project(&actions);
            let request =
                convert::request(format!("run:{run}:turn:{turn}"), value)?;
            let expected = request.clone();
            let definitions = request.tools.clone();
            Ok((request, expected, definitions, actions))
        })
        .await?;
    prepared.request = projected;
    Ok((prepared, request, expected, definitions, actions))
}

async fn execute<T: Send + 'static>(
    compute: composition_host::compute::ComputePool,
    mut request: crate::ModelRequest,
    convert: impl FnOnce(&mut crate::ModelRequest) -> Result<T> + Send + 'static,
) -> Result<(crate::ModelRequest, T)> {
    let bytes = crate::compute_payload::capacity(&request);
    let (request, converted) = compute
        .run(bytes, move || {
            tracing::debug!(
                event = "request_conversion_compute",
                thread = ?std::thread::current().id(),
                "拥有型请求转换进入计算域"
            );
            let converted = convert(&mut request);
            (request, converted)
        })
        .await
        .map_err(crate::compute_error::map)?;
    Ok((request, converted?))
}

#[cfg(test)]
#[path = "turn_conversion/tests.rs"]
mod tests;
