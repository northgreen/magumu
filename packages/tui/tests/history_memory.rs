//! 独立进程的Rust requested-live计数；不把RSS或累计申请当作存活内存
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicIsize, Ordering},
    time::Instant,
};
struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);
// SAFETY: 所有指针、布局及重分配语义原样委托System，计数不参与内存访问
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc调用方保证layout有效
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: 指针及其原始布局由GlobalAlloc调用方保证
        unsafe { System.dealloc(pointer, layout) };
    }
    unsafe fn realloc(
        &self,
        pointer: *mut u8,
        layout: Layout,
        size: usize,
    ) -> *mut u8 {
        // SAFETY: 直接遵循System与GlobalAlloc重分配契约
        let next = unsafe { System.realloc(pointer, layout, size) };
        if !next.is_null() {
            LIVE.fetch_add(
                size as isize - layout.size() as isize,
                Ordering::Relaxed,
            );
        }
        next
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;
fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}
async fn prepare(desktop: &DesktopSession) {
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 35,
        })
        .await
        .unwrap();
}
#[tokio::test]
#[ignore = "显式独立进程测量330次流式追加，不以机器速度作为功能门槛"]
async fn append_requested_live_curve() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let baseline = live();
            let app = Application::new();
            let magumu_run_controller::StartedSession { client, runtime: _runtime } = start_in_application(app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "memory".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let mut state = client.snapshot().await.unwrap();
            let session = state.agents[&agent].session;
            state.sessions.get_mut(&session).unwrap().messages = (0..100)
                .map(|_| Message::text("assistant", "历史段落 wrapped words 中文\n".repeat(100)))
                .collect();
            state.runs.insert(
                500,
                Run {
                    id: 500,
                    agent,
                    task: 501,
                    subject: magumu_session_api::ExecutionSubject::Task(501),
                    lease: 1,
                    state: RunState::Generating,
                    prompt: String::new(),
                    tools: vec![],
                    text: format!(
                        "```rust\n{}",
                        "fn example() { let value = 42; println!(\"中文\"); }\n".repeat(800)
                    ),
                    error: None,
                    steps: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    requests: vec![],
                },
            );
            state.agents.get_mut(&agent).unwrap().current = Some(501);
            let mut sequence = state.sequence;
            desktop
                .dispatch(InputAction::Snapshot(Box::new(state)))
                .await
                .unwrap();
            prepare(&desktop).await;
            let initial = live();
            eprintln!("requested_live append=0 bytes={initial}");
            let mut samples = Vec::new();
            let mut times = Vec::with_capacity(330);
            for step in 1..=330 {
                sequence += 1;
                let started = Instant::now();
                desktop
                    .dispatch(InputAction::TextDeltas(vec![Event {
                        sequence,
                        kind: EventKind::TextDelta {
                            run: 500,
                            text: "let appended_value = 12345;\n".into(),
                        },
                    }]))
                    .await
                    .unwrap();
                prepare(&desktop).await;
                times.push(started.elapsed().as_micros());
                if [50, 100, 200, 330].contains(&step) {
                    let bytes = live();
                    eprintln!(
                        "requested_live append={step} bytes={bytes} growth={}",
                        bytes - initial
                    );
                    samples.push(bytes);
                }
            }
            // 真实工作集可以随正文增大；旧全文版本不能随追加次数线性驻留
            assert!(samples[3] - samples[0] < 12 * 1024 * 1024);
            let usage = desktop.cache_usage();
            assert!(usage.markdown_bytes <= usage.markdown_budget);
            assert_eq!(usage.history_messages, 100);
            eprintln!("cache_usage visible={usage:?} requested_live={}", live());
            desktop
                .dispatch(InputAction::Key(crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('2'),
                    crossterm::event::KeyModifiers::ALT,
                )))
                .await
                .unwrap();
            prepare(&desktop).await;
            eprintln!(
                "cache_usage hidden={:?} requested_live={}",
                desktop.cache_usage(),
                live()
            );
            desktop
                .dispatch(InputAction::Key(crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('1'),
                    crossterm::event::KeyModifiers::ALT,
                )))
                .await
                .unwrap();
            prepare(&desktop).await;
            assert_eq!(desktop.cache_usage().history_messages, 100);
            let inspect = desktop.inspect().await.unwrap();
            assert!(!inspect.buffers.iter().any(|buffer| buffer.offline));
            drop(inspect);
            times.sort_unstable();
            eprintln!(
                "append_prepare_us n=330 p50={} p95={}",
                times[165], times[313]
            );
            desktop.close().await.unwrap();
            app.shutdown().await.unwrap();
            drop(client);
            drop(app);
            tokio::task::yield_now().await;
            eprintln!(
                "requested_live shutdown_bytes={} baseline_bytes={baseline}",
                live()
            );
        })
        .await;
}
