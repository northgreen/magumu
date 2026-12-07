//! 固定宿主只了解协议；库和Lua源码路径在启动时传入
use composition_compat::{Definition, Interfaces, Loader, LocalExecutor};
use composition_core::{FiberState, Runtime, View};
use composition_native::NativeLibrary;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut args = std::env::args().skip(1);
            let path =
                args.next().ok_or("用法：host 动态库路径 Lua脚本路径")?;
            let source =
                std::fs::read_to_string(args.next().ok_or("缺少Lua脚本路径")?)?;
            // SAFETY: 示例要求用户只传入可信库并遵守 ABI 内存及非阻塞合同；
            // runtime 与 executor 完成清理前一直保留 library 句柄
            let library = unsafe { NativeLibrary::open(path) }?;
            let interfaces = Interfaces::default();
            let name =
                interfaces.declare_contract(library.contract().clone())?;
            let executor = LocalExecutor::new();
            let mut loader = Loader::new(executor.clone(), interfaces);
            loader.backend("native", library.clone())?;
            loader.backend("lua", composition_lua::LuaJit)?;
            let runtime = Runtime::new_local();
            println!("加载接口：{name}");
            runtime
                .insert(
                    loader.load(Definition {
                        name: "native-provider".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![name.clone()],
                    })?,
                    View::default(),
                )
                .await?;
            let script = runtime
                .insert(
                    loader.load(Definition {
                        name: "script".into(),
                        backend: "lua".into(),
                        source,
                        inject: vec![name.into()],
                        provide: vec![],
                    })?,
                    View::default(),
                )
                .await?;
            let status = runtime.settle().await?;
            let failed = status
                .get(script)
                .filter(|f| f.state != FiberState::Active)
                .map(|f| format!("脚本失败：{:?}", f.error));
            // 先退役内核资源，再释放后端与执行器，最后检查实例及代码租约
            runtime.shutdown().await?;
            drop(loader);
            executor.close().await?;
            if library.live_instances() != 0 {
                return Err("模块仍有残留对象".into());
            }
            drop(library);
            if let Some(error) = failed {
                return Err(error.into());
            }
            println!("已清理全部模块实例");
            Ok(())
        })
        .await
}
