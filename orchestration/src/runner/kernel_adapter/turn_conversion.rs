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
    let (original, (request, expected, definitions)) =
        execute(compute, request, move |value| {
            let request =
                convert::request(format!("run:{run}:turn:{turn}"), value)?;
            let expected = request.clone();
            let definitions = request.tools.clone();
            Ok((request, expected, definitions))
        })
        .await?;
    prepared.request = original;
    Ok((prepared, request, expected, definitions))
}

async fn execute<T: Send + 'static>(
    compute: composition_host::compute::ComputePool,
    request: crate::ModelRequest,
    convert: impl FnOnce(&crate::ModelRequest) -> Result<T> + Send + 'static,
) -> Result<(crate::ModelRequest, T)> {
    let bytes = crate::compute_payload::capacity(&request);
    let (request, converted) = compute
        .run(bytes, move || {
            tracing::debug!(
                event = "request_conversion_compute",
                thread = ?std::thread::current().id(),
                "拥有型请求转换进入计算域"
            );
            let converted = convert(&request);
            (request, converted)
        })
        .await
        .map_err(crate::compute_error::map)?;
    Ok((request, converted?))
}

#[cfg(test)]
#[path = "turn_conversion/tests.rs"]
mod tests;
