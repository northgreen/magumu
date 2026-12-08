//! 测试专用：测试程序固定后才构建并加载语言组件，生产宿主不在运行时调用Cargo
pub fn library_path() -> std::path::PathBuf {
    // 并行工作树共享target时，允许测试调度器传入已固定的本轮库副本。
    // 仅测试代码读取此变量，生产加载器不探测环境中的随机路径。
    if let Some(path) = std::env::var_os("COMPOSITION_TEST_LANGUAGE_LIBRARY") {
        return std::path::PathBuf::from(path);
    }
    static PATH: std::sync::OnceLock<std::path::PathBuf> =
        std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let status = std::process::Command::new("cargo")
            .args(["build", "-p", "composition_language_lua"])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| root.join("target"));
        target.join("debug").join(format!(
            "{}composition_language_lua{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
    })
    .clone()
}
pub async fn install(app: &composition_host::Application) {
    let object = root(app).await;
    app.provide(
        composition_compat::language::contract("lua", 2),
        move |owner, executor| {
            let object = object.clone();
            Box::pin(async move {
                composition_host::language::discovery(&executor, owner, object)
            })
        },
    )
    .await
    .unwrap();
}
pub async fn root(
    app: &composition_host::Application,
) -> composition_compat::Object {
    app.start().await.unwrap();
    let library = unsafe {
        composition_native::NativeLibrary::open_versioned(library_path())
    }
    .unwrap();
    let scope = app.scope("test.language-generation", vec![]).await.unwrap();
    let object = library.object(&app.executor(), scope.context()).unwrap();
    composition_host::language::retain(scope, app.executor(), object).unwrap()
}
