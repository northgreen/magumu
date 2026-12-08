//! 显式回环模型夹具；只读取临时配置，支持真实工具→结果→最终回复。
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct ScriptedModel {
    pub config: PathBuf,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl ScriptedModel {
    /// 子进程只读取临时HOME与配置目录，始终连接显式回环夹具。
    pub fn command(&self) -> std::process::Command {
        let mut command =
            std::process::Command::new(env!("CARGO_BIN_EXE_magumu"));
        let root = self.config.parent().unwrap();
        command
            .env("HOME", root.join("home"))
            .env("XDG_CONFIG_HOME", root.join("isolated-config"))
            .env("XDG_STATE_HOME", root.join("isolated-state"))
            .env("XDG_CACHE_HOME", root.join("isolated-cache"))
            .env_remove("MAGUMU_CONFIG");
        command
    }
    pub fn start(directory: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let cancellation = stop.clone();
        let worker = thread::spawn(move || {
            while !cancellation.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => serve(socket),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("loopback listener: {error}"),
                }
            }
        });
        let mut config =
            serde_json::to_value(magumu::configuration::Config::demo())
                .unwrap();
        for role in config["roles"].as_array_mut().unwrap() {
            role["tools"] = serde_json::json!(["fs.list"]);
        }
        config["providers"] = serde_json::json!([{
            "name": "fixture",
            "adapter": "openai-chat-completions",
            "endpoint": format!("http://{address}/generate"),
            "models": [{"model": "scripted", "context_length": 32768}]
        }]);
        let path = directory.join("scripted-model-config.json");
        std::fs::write(&path, config.to_string()).unwrap();
        Self {
            config: path,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for ScriptedModel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}
fn serve(mut socket: TcpStream) {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let (start, length) = loop {
        let read = socket.read(&mut chunk).unwrap();
        assert!(read > 0, "request headers ended early");
        bytes.extend_from_slice(&chunk[..read]);
        assert!(bytes.len() < 8 * 1024 * 1024);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            break (end + 4, length);
        }
    };
    while bytes.len() < start + length {
        let read = socket.read(&mut chunk).unwrap();
        assert!(read > 0, "request body ended early");
        bytes.extend_from_slice(&chunk[..read]);
    }
    let request: serde_json::Value =
        serde_json::from_slice(&bytes[start..start + length]).unwrap();
    let last = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| {
            !message["content"]
                .as_str()
                .unwrap_or("")
                .starts_with("Runtime context (")
        })
        .unwrap();
    let delta = if last["role"] == "user" {
        // 工具目录还包含宿主工具，调用目标必须按发布身份选择。
        let list = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "t_66732e6c697374")
            .expect("夹具必须获得fs.list工具");
        assert_eq!(
            list["function"]["parameters"]["properties"]["path"]["type"],
            "string"
        );
        serde_json::json!({"tool_calls": [{
            "index": 0,
            "id": "fixture-list",
            "function": {
                "name": list["function"]["name"],
                "arguments": "{\"path\":\".\"}"
            }
        }]})
    } else {
        serde_json::json!({"content": format!("fixture completed {}",
            last["content"].as_str().unwrap_or(""))})
    };
    let event = serde_json::json!({"choices": [{"delta": delta}]});
    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
        Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
