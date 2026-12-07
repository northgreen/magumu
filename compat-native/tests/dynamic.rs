//! 固定宿主先生成，再编译未知模块；故障租约隔离在子进程中。
use composition_compat::*;
use composition_core::{FiberState, Runtime, View};
use composition_native::NativeLibrary;
use std::{cell::RefCell, path::PathBuf, rc::Rc};

#[path = "dynamic/fixture.rs"]
mod fixture;
#[path = "dynamic/revocation.rs"]
mod revocation;
#[path = "dynamic/scenarios.rs"]
mod scenarios;

fn definition(
    name: &str,
    inject: Vec<String>,
    provide: Vec<String>,
) -> Definition {
    Definition {
        name: name.into(),
        backend: "native-dynamic".into(),
        source: String::new(),
        inject: inject.into_iter().map(Into::into).collect(),
        provide,
    }
}

#[test]
fn fixed_host_loads_later_compiled_unknown_component_and_calls_lua_both_directions()
 {
    let mut fixture = fixture::Fixture::new();
    let (path, _) =
        fixture.build("service", include_str!("fixtures/module.rs"));
    let (automatic, package) =
        fixture.build("automatic", include_str!("fixtures/portable.rs"));
    let directory = fixture.directory().to_owned();
    // Faulted 会话按契约保留代码到进程退出。父进程等待退出后才回收库文件，
    // 从而同时覆盖失败清理和真实卸载，不能强清故障会话来凑资源归零。
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "isolated_dynamic_scenarios",
            "--ignored",
            "--nocapture",
        ])
        .env("NATIVE_REVIEW_SERVICE", path)
        .env("NATIVE_REVIEW_AUTOMATIC", automatic)
        .env("NATIVE_REVIEW_PACKAGE", package)
        .env("TMPDIR", &directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        scenarios::versioned_images(&directory),
        1,
        "故障会话映像应保留到子进程退出"
    );
    drop(fixture);
    assert!(!directory.exists(), "进程退出后所有临时映像和源码必须清理");
}

#[test]
#[ignore = "由固定宿主测试在隔离子进程调用"]
fn isolated_dynamic_scenarios() {
    let path =
        PathBuf::from(std::env::var_os("NATIVE_REVIEW_SERVICE").unwrap());
    let automatic =
        PathBuf::from(std::env::var_os("NATIVE_REVIEW_AUTOMATIC").unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(
            tokio::task::LocalSet::new()
                .run_until(run_scenarios(path, automatic)),
        );
}

const LUA: &str = r#"return function(ctx)
    local automatic=ctx:require('late.automatic/v1')
    local record=ctx:record('late_automatic_fixture::NeverSeenByHost',{
        label='before-callback',
        sequence=ctx:integer('18446744073709551615',false)
    })
    local relayed=automatic:relay(function(value)
        value.label='typed-native-callback'
        return value
    end,record)
    assert(relayed.label=='typed-native-callback')
    assert(tostring(relayed.sequence)=='18446744073709551615')
    assert(tostring(automatic:acquire())=='1')
    assert(ctx:invoke(automatic:callback(),'hello')=='native-returned:hello')
    local child=automatic:child()
    assert(tostring(child:count())=='0')
    local native=ctx:require('late.service/v1')
    ctx:provide('lua.proxy/v1',function(request)
        local echoed=native:echo(request)
        local callback=function(text)
            local nested=native:echo(request)
            assert(tostring(nested.number)=='18446744073709551615')
            return 'Lua:' .. text
        end
        return native:callback(callback,echoed.text)
    end)
end"#;

type Saved = Rc<RefCell<Option<(GuestContext, Object, Value, Value)>>>;

fn client(
    ctx: GuestContext,
    saved: Saved,
    name: String,
) -> LocalFuture<Result<Effect>> {
    Box::pin(async move {
        let request = Value::Record {
            type_name: "LateRequest".into(),
            fields: composition_compat::ValueMap::from([
                ("text".into(), Value::String("new module".into())),
                ("number".into(), Value::Unsigned(u64::MAX)),
            ]),
        };
        let value = ctx.call("lua.proxy/v1", request).await?;
        let object = ctx.require_object(&name).await?;
        let acquired = object.invoke(&ctx, "acquire", vec![]).await?;
        *saved.borrow_mut() = Some((ctx, object, value, acquired));
        Ok(Effect::read(Value::Null))
    })
}

async fn run_scenarios(path: PathBuf, automatic_path: PathBuf) {
    revocation::check(&path).await;
    let library = unsafe { NativeLibrary::open_versioned(&path) }.unwrap();
    let automatic_library =
        unsafe { NativeLibrary::open_versioned(automatic_path) }.unwrap();
    let interfaces = Interfaces::default();
    let name = interfaces
        .declare_contract(library.contract().clone())
        .unwrap();
    let automatic_name = interfaces
        .declare_contract(automatic_library.contract().clone())
        .unwrap();
    interfaces.declare("lua.proxy/v1").unwrap();
    let executor = LocalExecutor::new();
    let mut loader = Loader::new(executor.clone(), interfaces);
    loader
        .backend("automatic", automatic_library.clone())
        .unwrap();
    loader.backend("native-dynamic", library.clone()).unwrap();
    loader.backend("lua", composition_lua::LuaJit).unwrap();
    let runtime = Runtime::new_local();

    let mut automatic =
        definition("automatic-provider", vec![], vec![automatic_name.clone()]);
    automatic.backend = "automatic".into();
    runtime
        .insert(loader.load(automatic).unwrap(), View::default())
        .await
        .unwrap();
    let provider = runtime
        .insert(
            loader
                .load(definition("late-module", vec![], vec![name.clone()]))
                .unwrap(),
            View::default(),
        )
        .await
        .unwrap();
    let mut lua = definition(
        "lua",
        vec![name.clone(), automatic_name],
        vec!["lua.proxy/v1".into()],
    );
    lua.backend = "lua".into();
    lua.source = LUA.replace(
        "late_automatic_fixture",
        &std::env::var("NATIVE_REVIEW_PACKAGE").unwrap(),
    );
    let lua_id = runtime
        .insert(loader.load(lua).unwrap(), View::default())
        .await
        .unwrap();
    let saved: Saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let service = name.clone();
    let component = loader
        .native(
            definition(
                "client",
                vec![name.clone(), "lua.proxy/v1".into()],
                vec![],
            ),
            move |ctx, _| client(ctx, slot.clone(), service.clone()),
        )
        .unwrap();
    let client_id = runtime.insert(component, View::default()).await.unwrap();
    let status = runtime.settle().await.unwrap();
    for id in [provider, lua_id, client_id] {
        assert_eq!(
            status.get(id).unwrap().state,
            FiberState::Active,
            "{:?}",
            status.get(id)
        );
    }
    let (ctx, object, value, acquired) = saved.borrow().clone().unwrap();
    scenarios::binary_and_capabilities(&ctx, &object).await;
    scenarios::dynamic_objects_and_effects(&ctx, &object).await;
    let auto =
        scenarios::automatic_record(&automatic_library, &executor, &ctx).await;
    assert_eq!(value.string().unwrap(), "Lua:new module");
    assert!(matches!(acquired, Value::Unsigned(1)));
    assert!(library.clone().try_close().is_err(), "活对象不能卸载库");
    let root = object.invoke(&ctx, "root", vec![]).await.unwrap();
    assert!(matches!(root, Value::Object(_)));

    // 退休客户端必须执行 acquire 和错误输出携带的两份逆操作。
    runtime.retire(client_id).await.unwrap();
    runtime.settle().await.unwrap();
    scenarios::assert_count_zero(&runtime, &loader, name.clone()).await;
    let independent = scenarios::independent_context(&runtime, &loader).await;
    runtime.retire(provider).await.unwrap();
    runtime.settle().await.unwrap();
    scenarios::assert_stale(&object, &independent).await;
    let replacement = runtime
        .revise(
            provider,
            loader
                .load(definition("replacement", vec![], vec![name]))
                .unwrap(),
            View::default(),
        )
        .await
        .unwrap();
    let status = runtime.settle().await.unwrap();
    assert_eq!(status.get(replacement).unwrap().state, FiberState::Active);
    assert!(
        library.live_instances() >= 2,
        "旧句柄仍存在时旧实例必须继续保留代码"
    );
    scenarios::assert_stale(&object, &independent).await;

    runtime.shutdown().await.unwrap();
    drop(root);
    drop(auto);
    drop(object);
    saved.borrow_mut().take();
    drop(loader);
    executor.close().await.unwrap();
    assert_eq!(library.live_instances(), 0);
    assert_eq!(automatic_library.live_instances(), 0);
    assert!(automatic_library.try_close().is_ok());
    assert!(library.try_close().is_ok());
    assert_eq!(scenarios::versioned_images(&std::env::temp_dir()), 0);
    scenarios::failed_cleanup_keeps_code(&path).await;
}
