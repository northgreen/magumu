//! 使用仅等待stdin的真实worker核验操作系统限额；不启动模型或用户维护任务
use super::*;

#[test]
fn diagram_queue_is_bounded_and_releases_slots() {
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
        let mut worker = Worker(Command::new("/bin/sleep").arg("10").spawn().unwrap());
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
        let remaining = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
        assert_eq!(remaining, -1, "子进程必须已回收");
    }
}
