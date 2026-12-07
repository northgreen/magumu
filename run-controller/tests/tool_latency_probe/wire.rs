//! 回环 Responses 边界、精确工具回执和有界 HTTP 解析。
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub(super) type ProbeResult<T> = Result<T, String>;
const REQUEST_LIMIT: usize = 2_097_152;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// 只保存长度、类型和状态，原始正文留在临时内存。
#[derive(serde::Serialize)]
pub(super) struct Sample {
    pub index: usize,
    pub warmup: bool,
    pub initial_body_bytes: usize,
    pub next_body_bytes: usize,
    pub synthetic_initial_input_tokens: usize,
    pub synthetic_next_input_tokens: usize,
    pub history_verified_bytes: usize,
    pub history_verified_requests: usize,
    pub arguments_wire_type: &'static str,
    pub arguments_decoded_type: &'static str,
    pub flush_to_next_accept_ms: f64,
    pub flush_to_next_body_ms: f64,
    pub tool_status: &'static str,
    pub provider_status: &'static str,
    pub turn_status: &'static str,
}

fn body_length(header: &[u8]) -> ProbeResult<usize> {
    let header = std::str::from_utf8(header)
        .map_err(|e| format!("http.header_utf8: {e}"))?;
    let lengths: Vec<_> = header
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then_some(value.trim())
        })
        .collect();
    if lengths.len() != 1 {
        return Err("http.content_length: expected exactly one".into());
    }
    let length = lengths[0]
        .parse::<usize>()
        .map_err(|e| format!("http.content_length: {e}"))?;
    if length > REQUEST_LIMIT {
        return Err("http.body_limit: exceeded".into());
    }
    Ok(length)
}

async fn read_request(socket: &mut TcpStream) -> ProbeResult<(Value, usize)> {
    let mut bytes = Vec::new();
    let mut block = [0; 8192];
    loop {
        let n = socket
            .read(&mut block)
            .await
            .map_err(|e| format!("http.read: {e}"))?;
        if n == 0 {
            return Err("http.read: unexpected EOF".into());
        }
        bytes.extend_from_slice(&block[..n]);
        if bytes.len() > REQUEST_LIMIT + 65_536 {
            return Err("http.request_limit: exceeded".into());
        }
        let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
            if bytes.len() > 65_536 {
                return Err("http.header_limit: exceeded".into());
            }
            continue;
        };
        let length = body_length(&bytes[..end])?;
        if bytes.len() >= end + 4 + length {
            let payload =
                serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                    .map_err(|e| format!("http.body_json: {e}"))?;
            return Ok((payload, length));
        }
    }
}

async fn receive(
    listener: &TcpListener,
) -> ProbeResult<(TcpStream, Instant, Instant, Value, usize)> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let (mut socket, _) = listener
            .accept()
            .await
            .map_err(|e| format!("http.accept: {e}"))?;
        let accepted = Instant::now();
        let (payload, length) = read_request(&mut socket).await?;
        let body_parsed = Instant::now();
        Ok((socket, accepted, body_parsed, payload, length))
    })
    .await
    .map_err(|_| "http.receive: timeout_60s".to_string())?
}

async fn respond(
    socket: &mut TcpStream,
    output: Value,
    input_tokens: usize,
) -> ProbeResult<Instant> {
    let event = json!({
        "type": "response.completed",
        "response": {
            "status": "completed", "output": [output],
            "usage": {"input_tokens": input_tokens, "output_tokens": 10}
        }
    });
    let body = format!("data: {event}\r\n\r\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        socket.write_all(header.as_bytes()).await?;
        socket.write_all(body.as_bytes()).await?;
        socket.flush().await?;
        Ok::<_, std::io::Error>(Instant::now())
    })
    .await
    .map_err(|_| "http.flush: timeout_60s".to_string())?
    .map_err(|e| format!("http.flush: {e}"))
}

fn verify_tool(payload: &Value, id: &str, expected: &str) -> ProbeResult<()> {
    let input = payload["input"]
        .as_array()
        .ok_or("tool.input: expected array")?;
    let outputs: Vec<_> = input
        .iter()
        .filter(|item| {
            item["type"] == "function_call_output" && item["call_id"] == id
        })
        .collect();
    if outputs.len() != 1 {
        return Err(format!("tool.call_id: expected one exact {id}"));
    }
    let text = outputs[0]["output"]
        .as_str()
        .ok_or("tool.output: expected JSON string")?;
    let envelope: Value = serde_json::from_str(text)
        .map_err(|e| format!("tool.envelope_json: {e}"))?;
    if envelope["ok"] != true {
        return Err("tool.execution: expected ok=true".into());
    }
    if envelope["result"]["text"].as_str() != Some(expected)
        || envelope["result"]["complete"] != true
    {
        return Err("tool.text: expected exact complete UTF8 file".into());
    }
    Ok(())
}

async fn serve_sample(
    listener: &TcpListener,
    expected: &str,
    index: usize,
    warmup: bool,
    prior: &str,
) -> ProbeResult<Sample> {
    let (mut first, _, _, payload, initial_body_bytes) =
        receive(listener).await?;
    super::history::verify_request(&payload, prior)?;
    let tools = payload["tools"]
        .as_array()
        .ok_or("provider.tools: expected array")?;
    if !tools.iter().any(|t| t["name"] == "t_66732e72656164") {
        return Err("provider.tools: missing fs.read".into());
    }
    let id = format!("probe_read_{index}");
    let arguments = json!({"path": "probe.txt", "max_bytes": 4096});
    let flushed = respond(
        &mut first,
        json!({
            "type": "function_call", "id": format!("fc_{id}"),
            "call_id": id, "name": "t_66732e72656164",
            "arguments": arguments.to_string(), "status": "completed"
        }),
        initial_body_bytes.div_ceil(4),
    )
    .await?;
    drop(first);
    let (mut next, accepted, body_parsed, payload, next_body_bytes) =
        receive(listener).await?;
    super::history::verify_request(&payload, prior)?;
    verify_tool(&payload, &id, expected)?;
    respond(
        &mut next,
        json!({
            "type": "message", "id": format!("final_{index}"),
            "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": "读取完成",
                "annotations": []}]
        }),
        next_body_bytes.div_ceil(4),
    )
    .await?;
    Ok(Sample {
        index,
        warmup,
        initial_body_bytes,
        next_body_bytes,
        synthetic_initial_input_tokens: initial_body_bytes.div_ceil(4),
        synthetic_next_input_tokens: next_body_bytes.div_ceil(4),
        history_verified_bytes: prior.len(),
        history_verified_requests: 2,
        arguments_wire_type: "string",
        arguments_decoded_type: "object",
        flush_to_next_accept_ms: accepted.duration_since(flushed).as_secs_f64()
            * 1000.0,
        flush_to_next_body_ms: body_parsed
            .duration_since(flushed)
            .as_secs_f64()
            * 1000.0,
        tool_status: "ok_exact_text",
        provider_status: "completed",
        turn_status: "pending_verification",
    })
}

/// 每个样本包含一个普通轮次、一次真实读取和一个最终模型消息。
pub(super) async fn serve(
    listener: TcpListener,
    expected: String,
    warmup: usize,
    measured: usize,
    completed: tokio::sync::mpsc::Sender<usize>,
    prior: String,
) -> ProbeResult<Vec<Sample>> {
    let mut samples = Vec::new();
    for index in 0..warmup + measured {
        let sample = tokio::time::timeout(Duration::from_secs(125), async {
            let sample = serve_sample(
                &listener,
                &expected,
                index,
                index < warmup,
                &prior,
            )
            .await?;
            // 最终正文已 flush，此后允许客户端查询轮次终态。
            completed
                .send(index)
                .await
                .map_err(|_| format!("sample.{index}: receiver_closed"))?;
            Ok::<_, String>(sample)
        })
        .await
        .map_err(|_| format!("sample.{index}: timeout_125s"))??;
        samples.push(sample);
    }
    Ok(samples)
}
