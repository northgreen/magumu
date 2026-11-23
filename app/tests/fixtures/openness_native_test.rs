use composition_compat::{
    ComponentValue, ExportObject, GuestContext, Result, Value, component_interface, language,
};
use composition_host::{
    Application, Component,
    graph::{GraphAuthority, GraphControlClient},
};
use sha2::{Digest, Sha256};
use std::{cell::Cell, path::Path, rc::Rc};

#[derive(Component)]
struct JournalProbe {
    #[input]
    committed: Rc<Cell<u64>>,
}
#[component_interface(namespace = "agent", name = "journal", version = 2)]
impl JournalProbe {
    pub fn append(&self, snapshot: next_agent::Snapshot) -> Result<next_agent::Result<()>> {
        self.committed.set(snapshot.sequence);
        Ok(Ok(()))
    }
}
pub async fn check_native_persistence() {
    let app = Application::new();
    app.start().await.unwrap();
    let committed = Rc::new(Cell::new(0));
    app.install::<JournalProbe>(JournalProbeInputs {
        committed: committed.clone(),
    })
    .await
    .unwrap();
    assert_eq!(
        JournalProbe::contract().fingerprint().unwrap(),
        next_agent::components::journal::contract()
            .fingerprint()
            .unwrap()
    );
    let temporary = tempfile::tempdir().unwrap();
    // 先固定运行宿主，再构建宿主完全未知的后端；只编译独立cdylib
    let executable = std::env::current_exe().unwrap();
    let fixed_host = Sha256::digest(std::fs::read(&executable).unwrap());
    let artifact = build_backend(temporary.path());
    assert_eq!(
        Sha256::digest(std::fs::read(executable).unwrap()),
        fixed_host
    );
    eprintln!("OPENNESS fixed_host_sha256={fixed_host:x}");
    let library = unsafe { composition_native::NativeLibrary::open_versioned(artifact) }.unwrap();
    let code_owner = app
        .scope_root("late-native-code-generation", vec![])
        .await
        .unwrap();
    let root = library
        .object(&app.executor(), code_owner.context())
        .unwrap();
    let root = composition_host::language::retain(code_owner, app.executor(), root).unwrap();
    app.provide(
        language::contract("journal-audit", 2),
        move |owner, executor| {
            let root = root.clone();
            Box::pin(async move { composition_host::language::discovery(&executor, owner, root) })
        },
    )
    .await
    .unwrap();
    let owner = app
        .scope_root("native-product-subject", vec![])
        .await
        .unwrap();
    let issuer = GraphAuthority::new(app.clone());
    let grant = issuer.approve_graph_control(owner.context()).unwrap();
    let graph = GraphControlClient::new(grant.control.object, owner.context()).unwrap();
    let before = app
        .scope_root("journal-before", vec!["agent.journal/v2".into()])
        .await
        .unwrap();
    append(&before.context(), 7).await.unwrap();
    assert_eq!(committed.get(), 7);
    before.close().await.unwrap();
    let protocol = next_agent::components::journal::contract();
    let mut definition = super::openness_support::definition(
        "native-persistence",
        &serde_json::to_string(&protocol).unwrap(),
        vec![protocol],
    );
    definition.factory.backend = "journal-audit".into();
    definition.factory.limits = language::Limits {
        instructions: None,
        wall_time_ms: None,
        memory_bytes: None,
        restricted_globals: false,
        no_stdout: true,
    };
    let revision = graph.define(0, definition).await.unwrap().unwrap();
    let path = temporary.path().join("actual-checkpoints");
    let candidate = graph
        .prepare(
            revision,
            "native-persistence".into(),
            Value::String(path.to_str().unwrap().into()),
        )
        .await
        .unwrap()
        .unwrap();
    let instance = graph.replace(revision, candidate).await.unwrap().unwrap();
    let caller = app
        .scope_root("journal-after", vec!["agent.journal/v2".into()])
        .await
        .unwrap();
    append(&caller.context(), 8).await.unwrap();
    append(&caller.context(), 9).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "8\n9\n");
    assert_eq!(committed.get(), 7, "不能继续执行被替换的检查点策略");
    issuer.revoke(grant.id).unwrap();
    assert!(matches!(
        append(&caller.context(), 10).await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "8\n9\n");
    caller.close().await.unwrap();
    drop(graph);
    drop(issuer);
    super::openness_support::assert_drained(&app, instance).await;
    assert_eq!(library.live_instances(), 0);
    eprintln!("OPENNESS native_instances=0 persisted_sequences=8,9");
    let output = std::process::Command::new("cargo")
        .args(["clean", "-p", "openness_late_native", "--manifest-path"])
        .arg(temporary.path().join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
async fn append(context: &GuestContext, sequence: u64) -> Result<()> {
    let journal = context.require_object("agent.journal/v2").await?;
    let snapshot = next_agent::Snapshot {
        sequence,
        ..Default::default()
    };
    let reply = journal
        .invoke(context, "append", vec![snapshot.into_value()?])
        .await?;
    <next_agent::Result<()>>::from_value(reply)?
        .map_err(|error| composition_compat::Error::Script(error.to_string()))
}
fn build_backend(directory: &Path) -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifest = format!(
        "[package]\nname='openness_late_native'\nversion='0.1.0'\nedition='2024'\n\
         [lib]\ncrate-type=['cdylib']\npath='lib.rs'\n\
         [dependencies]\ncomposition_compat={{path={:?}}}\n\
         composition_native={{path={:?}}}\nserde_json='1'\n\
         [profile.dev]\ndebug=0\nincremental=false\n",
        root.join("compat"),
        root.join("compat-native"),
    );
    std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(directory.join("lib.rs"), include_str!("openness_native.rs")).unwrap();
    let output = std::process::Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(directory.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    target.join("debug").join(format!(
        "{}openness_late_native{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}
