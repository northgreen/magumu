//! 独立动态库的 Tokio 副本真正创建进程、计时器和 LocalSet 任务。
use composition_compat::{Contract, InterfaceId, Method, Shape};
use composition_native::{
    Wire,
    sdk::{Module, NativeEffect},
};
use std::{collections::BTreeMap, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn module() -> Module {
    let contract = Contract {
        interface: InterfaceId {
            namespace: "late".into(),
            name: "async_io".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "process".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "callback".into(),
                Method {
                    arguments: vec![Shape::Callable],
                    output: Shape::String,
                },
            ),
            (
                "network".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "error_effect".into(),
                Method {
                    arguments: vec![Shape::Callable],
                    output: Shape::String,
                },
            ),
        ]),
    };
    Module::new(contract, |host, method, mut arguments| {
        Box::pin(async move {
            if method == "network" {
                let Some(Wire::String(address)) = arguments.pop() else {
                    return Err("缺少回环地址".into());
                };
                let mut socket = tokio::net::TcpStream::connect(address)
                    .await
                    .map_err(|error| error.to_string())?;
                socket
                    .write_all(b"request")
                    .await
                    .map_err(|error| error.to_string())?;
                let mut bytes = [0; 8];
                socket
                    .read_exact(&mut bytes)
                    .await
                    .map_err(|error| error.to_string())?;
                return Ok(NativeEffect::read(Wire::String(
                    String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())?,
                )));
            }
            if method == "error_effect" {
                let Some(Wire::Host(callback)) = arguments.pop() else {
                    return Err("缺少清理回调".into());
                };
                return Ok(NativeEffect {
                    value: Err("explicit-module-error".into()),
                    undo: Some(Box::new(move |cleanup| {
                        Box::pin(async move {
                            cleanup
                                .call(callback.id, "$call", vec![Wire::String("cleanup".into())])
                                .await
                        })
                    })),
                });
            }
            let child = tokio::task::spawn_local(async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let output = tokio::process::Command::new("sh")
                    .args(["-c", "printf module-reactor"])
                    .output()
                    .await
                    .map_err(|error| error.to_string())?;
                String::from_utf8(output.stdout).map_err(|error| error.to_string())
            });
            let output = child.await.map_err(|error| error.to_string())??;
            if method == "callback" {
                let Some(Wire::Host(capability)) = arguments.pop() else {
                    return Err("缺少宿主回调".into());
                };
                let output = host
                    .call(capability.id, "$call", vec![Wire::String(output)])
                    .await?;
                return Ok(NativeEffect::read(output));
            }
            Ok(NativeEffect::read(Wire::String(output)))
        })
    })
}
composition_native::export_async_module!(module);
