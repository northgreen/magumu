//! 单请求 ABI 通道只由短时交换占用，SDK 读写通过本地双工管道复用。
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_acp_protocol::{Transport, TransportClient};
use std::rc::Rc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

pub(crate) type Lane = Rc<tokio::sync::Mutex<()>>;

pub(crate) async fn pump(
    context: CallContext,
    transport: ServiceRef<Transport>,
    mut pipe: tokio::io::DuplexStream,
    lane: Lane,
    stop: CancellationToken,
) -> magumu_orchestration::Result<()> {
    let transport =
        TransportClient::new(transport.object, context).map_err(foreign)?;
    let mut outgoing = vec![0; 65536];
    loop {
        let count = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            result = pipe.read(&mut outgoing) => {
                match result {
                    Ok(0) => break,
                    Ok(count) => count,
                    Err(error) => return Err(error.into()),
                }
            },
            _ = tokio::time::sleep(std::time::Duration::from_millis(2)) => 0,
        };
        let packet = {
            let _turn = lane.lock().await;
            transport
                .exchange(composition_compat::Bytes(outgoing[..count].to_vec()))
                .await
                .map_err(foreign)??
        };
        if !packet.bytes.0.is_empty() {
            tokio::select! {
                _ = stop.cancelled() => break,
                result = pipe.write_all(&packet.bytes.0) => result?,
            }
        }
        if packet.eof {
            break;
        }
    }
    Ok(())
}
pub(crate) fn foreign(
    error: impl std::fmt::Display,
) -> magumu_orchestration::Error {
    magumu_orchestration::Error::Protocol(error.to_string())
}
