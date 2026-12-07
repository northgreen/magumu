//! 抽象launcher仍启动真实进程，核验堵塞输入/输出不会逃出父进程墙钟
use super::*;

fn fixture(mode: &str) -> Worker {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--exact",
        "diagram::process::lifecycle_tests::child_fixture",
        "--ignored",
        "--nocapture",
    ]);
    command.env("DIAGRAM_TEST_MODE", mode);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    command.stderr(Stdio::null());
    Worker::launch(command).unwrap()
}

#[test]
#[ignore = "由父测试通过独立子进程调用，不影响测试宿主限额"]
fn child_fixture() {
    match std::env::var("DIAGRAM_TEST_MODE").unwrap().as_str() {
        "blocked" => std::thread::sleep(Duration::from_secs(10)),
        "overflow" => {
            let mut out = std::io::stdout().lock();
            out.write_all(&vec![b'a'; OUTPUT_BYTES as usize + 1])
                .unwrap();
        }
        #[cfg(unix)]
        "memory" => {
            platform::limits().unwrap();
            // SAFETY:仅申请匿名映射，无文件/指针输入；失败时不解引用
            let memory = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    256 * 1024 * 1024,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            assert_eq!(
                memory,
                libc::MAP_FAILED,
                "内核必须拒绝超过地址空间预算的映射"
            );
        }
        #[cfg(windows)]
        "memory" => {
            use windows_sys::Win32::System::Memory::{
                MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
            };
            // EOF是父进程完成Job附加后的放行信号，避免启动竞态
            let mut bytes = Vec::new();
            std::io::stdin().read_to_end(&mut bytes).unwrap();
            platform::verify_attachment().unwrap();
            // SAFETY:只请求私有提交内存；测试不解引用返回值
            let memory = unsafe {
                VirtualAlloc(
                    std::ptr::null_mut(),
                    256 * 1024 * 1024,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_READWRITE,
                )
            };
            assert!(memory.is_null(), "Job必须拒绝超过预算的提交内存");
        }
        other => panic!("未知测试模式: {other}"),
    }
}

fn request(source: String) -> Request {
    Request {
        source,
        generation: 1,
        options: Options {
            timeout_ms: 30,
            ..Options::default()
        },
    }
}

#[test]
fn blocked_input_timeout_and_cancel_are_bounded_and_reaped() {
    let _guard = TEST_PROCESS_LOCK.lock().unwrap();
    for cancelled in [false, true] {
        // 故意越过源码校验测试传输层；填满管道后writer必须仍受墙钟控制
        let request = request("a".repeat(1024 * 1024));
        let token = tokio_util::sync::CancellationToken::new();
        if cancelled {
            token.cancel();
        }
        let mut pid = 0;
        let start = Instant::now();
        let result = run_with_launcher(&request, &token, || {
            let worker = fixture("blocked");
            pid = worker.0.id();
            Ok(worker)
        });
        assert_eq!(
            result,
            Err(if cancelled {
                Failure::Cancelled
            } else {
                Failure::Timeout
            })
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        #[cfg(unix)]
        // SAFETY:只检查已由Worker回收的本测试子进程
        assert_eq!(
            unsafe {
                libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG)
            },
            -1
        );
        #[cfg(windows)]
        assert_ne!(pid, 0);
    }
}

#[test]
fn oversized_child_output_is_bounded() {
    let _guard = TEST_PROCESS_LOCK.lock().unwrap();
    let mut request = request("flowchart LR\nA-->B".into());
    request.options.timeout_ms = 1000;
    assert_eq!(
        run_with_launcher(
            &request,
            &tokio_util::sync::CancellationToken::new(),
            || { Ok(fixture("overflow")) }
        ),
        Err(Failure::GridBudget)
    );
}

#[test]
fn installed_worker_path_with_spaces_and_shell_characters_renders() {
    let _guard = TEST_PROCESS_LOCK.lock().unwrap();
    let directory = tempfile::Builder::new()
        .prefix("diagram install ; & ")
        .tempdir()
        .unwrap();
    let installed = directory.path().join(format!(
        "magumu-diagram-worker{}",
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::copy(worker_path().unwrap(), &installed).unwrap();
    let mut request = request("mindmap\n  root((中文))\n    branch".into());
    request.options.timeout_ms = 1000;
    let output = run_with_launcher(
        &request,
        &tokio_util::sync::CancellationToken::new(),
        || {
            let mut command = Command::new(installed);
            command
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            Worker::launch(command)
        },
    )
    .unwrap();
    assert!(output.contains("branch"));
    assert!(output.contains("中文"));
}

#[cfg(any(unix, windows))]
#[test]
fn kernel_rejects_real_worker_memory_growth() {
    let mut worker = fixture("memory");
    drop(worker.0.stdin.take());
    assert!(worker.0.wait().unwrap().success());
}
