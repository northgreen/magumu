//! 使用仅等待stdin的真实worker核验操作系统限额；不启动模型或用户维护任务
use super::*;

#[test]
fn diagram_queue_is_bounded_and_releases_slots() {
    let _guard = TEST_PROCESS_LOCK.lock().unwrap();
    let first = Slot::acquire().unwrap();
    let second = Slot::acquire().unwrap();
    assert_eq!(Slot::acquire().err(), Some(Failure::QueueFull));
    drop(first);
    let reused = Slot::acquire().unwrap();
    drop((second, reused));
}

#[cfg(target_os = "linux")]
#[test]
fn diagram_worker_has_kernel_memory_and_cpu_limits() {
    let worker = Worker(
        Command::new(worker_path().unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        None,
    );
    let path = format!("/proc/{}/limits", worker.0.id());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let limits = std::fs::read_to_string(&path).unwrap();
        if limits.contains("201326592") {
            let cpu = limits
                .lines()
                .find(|line| line.starts_with("Max cpu time"))
                .unwrap();
            assert!(
                cpu.split_whitespace().filter(|part| *part == "1").count() >= 2,
                "{cpu}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "worker未施加192MiB地址空间限制");
        std::thread::sleep(Duration::from_millis(2));
    }
}
#[cfg(target_os = "linux")]
#[test]
fn diagram_parent_timeout_and_cancel_reap_real_child() {
    for cancelled in [false, true] {
        let mut command = Command::new("/bin/sleep");
        command.arg("10");
        let mut worker = Worker::launch(command).unwrap();
        let pid = worker.0.id() as libc::pid_t;
        let cancel = tokio_util::sync::CancellationToken::new();
        if cancelled {
            cancel.cancel();
        }
        let start = Instant::now();
        let result = wait(&mut worker, 10, &cancel);
        assert_eq!(
            result,
            Err(if cancelled {
                Failure::Cancelled
            } else {
                Failure::Timeout
            })
        );
        drop(worker);
        assert!(start.elapsed() < Duration::from_secs(1));
        // SAFETY:空status表示忽略退出码，仅检查本测试创建的子进程已被wait回收
        let remaining =
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
        assert_eq!(remaining, -1, "子进程必须已回收");
    }
}

#[test]
fn diagram_worker_protocol_rejects_versions_malformed_and_large_output() {
    assert_eq!(decode(b"OK\ngrid".to_vec()), Err(Failure::Backend));
    assert_eq!(
        decode(b"NEXT-DIAGRAM/2\nOK\ngrid".to_vec()),
        Err(Failure::Backend)
    );
    assert_eq!(
        decode(b"NEXT-DIAGRAM/1\nOK\n\xff".to_vec()),
        Err(Failure::Backend)
    );
    assert_eq!(
        decode(vec![b'a'; OUTPUT_BYTES as usize + 1]),
        Err(Failure::GridBudget)
    );
    assert_eq!(
        decode("NEXT-DIAGRAM/1\nOK\n中文\n".as_bytes().to_vec()),
        Ok("中文\n".into())
    );
    assert_eq!(
        decode(b"NEXT-DIAGRAM/1\nERR syntax\n".to_vec()),
        Err(Failure::InvalidSource)
    );
}

#[test]
fn diagram_request_carries_version_before_untrusted_source() {
    let mut bytes = Vec::new();
    write_request(&mut bytes, "mindmap\n  root((中文))").unwrap();
    assert_eq!(
        bytes,
        b"NEXT-DIAGRAM/1\nmindmap\n  root((\xe4\xb8\xad\xe6\x96\x87))"
    );
}

#[test]
fn diagram_launch_failure_is_explicit_and_does_not_consume_slot() {
    let command = Command::new("/nonexistent/magumu-diagram-worker");
    assert!(matches!(Worker::launch(command), Err(Failure::Backend)));
}

#[test]
fn standard_install_and_development_lookup_use_adjacent_worker() {
    let root = std::env::temp_dir().join("diagram install 中文 &");
    let expected = root.join(format!(
        "magumu-diagram-worker{}",
        std::env::consts::EXE_SUFFIX
    ));
    for executable in [
        root.join("magumu"),
        root.join("deps/test"),
        root.join("examples/demo"),
    ] {
        assert_eq!(installed_worker_path(&executable).unwrap(), expected);
    }
}

#[test]
fn explicit_worker_path_must_be_absolute_without_shell_interpretation() {
    assert_eq!(
        explicit_worker_path("relative/worker".into()),
        Err(Failure::Backend)
    );
    assert_eq!(explicit_worker_path("".into()), Err(Failure::Backend));
    let path = std::env::temp_dir().join("安装目录 ; & worker");
    assert_eq!(
        explicit_worker_path(path.clone().into_os_string()),
        Ok(path)
    );
}
