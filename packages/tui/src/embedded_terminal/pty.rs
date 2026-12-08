//! PTY ownership and bounded nonblocking transport; dropping a session reaps it.
use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};

pub(super) struct Session {
    #[cfg(test)]
    pub stats: Arc<Stats>,
    pub screen: Arc<Mutex<vt100::Parser<super::replies::Replies>>>,
    master: File,
    child: Child,
    input: Option<mpsc::SyncSender<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Session {
    pub fn spawn(
        argv: &[String],
        rows: u16,
        cols: u16,
        history: usize,
        changed: tokio::sync::watch::Sender<u64>,
    ) -> std::io::Result<Self> {
        let program = argv
            .first()
            .ok_or_else(|| std::io::Error::other("empty terminal argv"))?;
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes both descriptors; all pointers are valid.
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: openpty returned two fresh descriptors; each is owned
        // exactly once by the File that takes it.
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        // Parent descriptors must never leak into later component subprocesses.
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            // SAFETY: both descriptors are live and owned by the Files above;
            // F_SETFD only updates descriptor flags.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        let mut command = Command::new(program);
        command
            .args(&argv[1..])
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: pre_exec runs after fork before exec; the closure only calls
        // async-signal-safe libc functions and allocates nothing.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        let screen = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            rows,
            cols,
            history,
            super::replies::Replies::default(),
        )));
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Stats::default());
        let (input, receiver) = mpsc::sync_channel(64);
        let mut session = Self {
            #[cfg(test)]
            stats: stats.clone(),
            screen,
            master,
            child,
            input: Some(input),
            stop,
            worker: None,
        };
        let io = session.master.try_clone()?;
        // SAFETY: io is a live descriptor. F_GETFL/F_SETFL only access
        // descriptor flags; O_NONBLOCK belongs to the shared open file
        // description, so it also affects session.master.
        let flags = unsafe { libc::fcntl(io.as_raw_fd(), libc::F_GETFL) };
        // SAFETY: io remains live for this call; F_SETFL only updates the
        // shared open file description flags.
        if flags < 0
            || unsafe {
                libc::fcntl(
                    io.as_raw_fd(),
                    libc::F_SETFL,
                    flags | libc::O_NONBLOCK,
                )
            } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let parser = session.screen.clone();
        let stop = session.stop.clone();
        session.worker = Some(
            std::thread::Builder::new()
                .name("terminal-pty".into())
                .spawn(move || {
                    transport(io, receiver, parser, stop, changed, stats)
                })?,
        );
        Ok(session)
    }
    pub fn write(&self, bytes: Vec<u8>) -> std::io::Result<()> {
        if bytes == [3] {
            // Honor the guest's ISIG/VINTR mode before queued device replies.
            // A saturated tty may accept a byte while its line discipline is
            // throttled; signal the foreground job directly in signal mode.
            if self.interrupt_foreground()? {
                return Ok(());
            }
            let mut master = &self.master;
            match master.write(&bytes) {
                Ok(1) => return Ok(()),
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    return Err(std::io::Error::other(
                        "terminal raw input backpressure",
                    ));
                }
                Err(error) => return Err(error),
                _ => {
                    return Err(std::io::Error::other(
                        "terminal interrupt write failed",
                    ));
                }
            }
        }
        if bytes.len() > 262_144 {
            return Err(std::io::Error::other("terminal input exceeds 256KiB"));
        }
        self.input
            .as_ref()
            .ok_or_else(|| std::io::Error::other("terminal closed"))?
            .try_send(bytes)
            .map_err(|e| {
                std::io::Error::other(format!(
                    "terminal input backpressure: {e}"
                ))
            })
    }
    pub fn resize(&self, rows: u16, cols: u16) -> std::io::Result<()> {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: master is a live pty descriptor and size is initialized;
        // TIOCSWINSZ only reads that winsize.
        if unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size)
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        self.screen
            .lock()
            .unwrap()
            .screen_mut()
            .set_size(rows, cols);
        Ok(())
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    /// 主进程是会话的生命周期边界，后代持有PTY也须回收。
    pub fn has_exited(&mut self) -> std::io::Result<bool> {
        self.child.try_wait().map(|status| status.is_some())
    }
    fn interrupt_foreground(&self) -> std::io::Result<bool> {
        let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: master is live and attributes points to writable storage
        // large enough for termios.
        if unsafe {
            libc::tcgetattr(self.master.as_raw_fd(), attributes.as_mut_ptr())
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: tcgetattr succeeded and initialized the whole termios.
        let attributes = unsafe { attributes.assume_init() };
        if attributes.c_lflag & libc::ISIG == 0
            || attributes.c_cc[libc::VINTR] != 3
        {
            return Ok(false);
        }
        // SAFETY: master is live; tcgetpgrp reads the foreground group and
        // takes no pointer.
        let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        // SAFETY: a positive group is the foreground pgrp; the negative pid
        // selects exactly that process group for SIGINT.
        if group <= 0 || unsafe { libc::kill(-group, libc::SIGINT) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(true)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.input.take();
        let exited = matches!(self.child.try_wait(), Ok(Some(_)));
        terminate_session(self.child.id(), exited);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn transport(
    mut io: File,
    input: mpsc::Receiver<Vec<u8>>,
    parser: Arc<Mutex<vt100::Parser<super::replies::Replies>>>,
    stop: Arc<AtomicBool>,
    changed: tokio::sync::watch::Sender<u64>,
    stats: Arc<Stats>,
) {
    let mut bytes = [0; 16_384];
    let mut pending = Vec::new();
    let mut offset = 0;
    while !stop.load(Ordering::Acquire) {
        if offset > 0 {
            pending.drain(..offset);
            offset = 0;
        }
        if pending.is_empty() {
            pending = input.try_recv().unwrap_or_default();
        }
        // Each parsed batch can emit at most 4KiB of replies. Stop reading
        // guest output before reaching the fixed reply/input transport budget.
        let readable = pending.len() <= MAX_PENDING - MAX_REPLIES;
        stats
            .peak_pending
            .fetch_max(pending.len(), Ordering::Relaxed);
        if !readable {
            stats.read_pauses.fetch_add(1, Ordering::Relaxed);
        }
        let mut fd = libc::pollfd {
            fd: io.as_raw_fd(),
            events: if readable { libc::POLLIN } else { 0 }
                | if pending.is_empty() { 0 } else { libc::POLLOUT },
            revents: 0,
        };
        // SAFETY: fd is one initialized pollfd; poll may update revents only.
        if unsafe { libc::poll(&mut fd, 1, 20) } < 0 {
            break;
        }
        if fd.revents & libc::POLLOUT != 0 {
            match io.write(&pending[offset..]) {
                Ok(n) => offset += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
        if fd.revents & libc::POLLIN != 0 {
            match io.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    {
                        let mut parser = parser.lock().unwrap();
                        parser.process(&bytes[..n]);
                        pending.extend(std::mem::take(
                            &mut parser.callbacks_mut().0,
                        ));
                        debug_assert!(pending.len() <= MAX_PENDING);
                    }
                    changed.send_modify(|v| *v = v.wrapping_add(1));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        } else if fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            break;
        }
    }
}
const MAX_REPLIES: usize = 4096;
const MAX_PENDING: usize = 262_144 + MAX_REPLIES;
#[derive(Default)]
pub(super) struct Stats {
    pub peak_pending: AtomicUsize,
    pub read_pauses: AtomicUsize,
}
fn terminate_session(pid: u32, exited: bool) {
    if !exited {
        // SAFETY: pid is the live child process handle owned by this session;
        // SIGSTOP only suspends that process.
        unsafe {
            libc::kill(pid as i32, libc::SIGSTOP);
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(entries) = std::fs::read_dir("/proc") {
        let processes = entries
            .flatten()
            .filter_map(|entry| {
                let member =
                    entry.file_name().to_string_lossy().parse::<i32>().ok()?;
                let stat =
                    std::fs::read_to_string(entry.path().join("stat")).ok()?;
                let (_, fields) = stat.rsplit_once(") ")?;
                let mut fields = fields.split_whitespace();
                fields.next()?;
                let parent = fields.next()?.parse::<i32>().ok()?;
                Some((member, parent))
            })
            .collect::<Vec<_>>();
        let mut owned = std::collections::BTreeSet::new();
        if !exited {
            owned.insert(pid as i32);
        }
        loop {
            let before = owned.len();
            for &(member, parent) in &processes {
                // try_wait已回收主进程，原pid可能已被系统复用。
                if exited && member == pid as i32 {
                    continue;
                }
                // Also includes jobs that deliberately detach into another session.
                // SAFETY: member is a parsed live pid from /proc; getsid takes
                // no pointer and kill only targets that pid.
                if owned.contains(&parent)
                    || unsafe { libc::getsid(member) } == pid as i32
                {
                    owned.insert(member);
                    // SAFETY: member is live in this scan; SIGSTOP only
                    // suspends that member while the tree is frozen.
                    unsafe {
                        libc::kill(member, libc::SIGSTOP);
                    }
                }
            }
            if before == owned.len() {
                break;
            }
        }
        for member in owned {
            if exited && member == pid as i32 {
                continue;
            }
            // SAFETY: member was observed in this scan and is targeted by
            // numeric pid only; SIGKILL has no pointer arguments.
            unsafe {
                libc::kill(member, libc::SIGKILL);
            }
        }
    }
    // SAFETY: pid is the session child and its process group; negative pid
    // selects the group. Both calls take only integer arguments.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
        if !exited {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
}
