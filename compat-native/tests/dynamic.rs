use composition_compat::*;
use composition_core::{FiberState, Runtime, View};
use composition_native::NativeLibrary;
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc};
fn definition(name: &str, inject: Vec<String>, provide: Vec<String>) -> Definition {
    Definition {
        name: name.into(),
        backend: "native-dynamic".into(),
        source: String::new(),
        inject,
        provide,
    }
}
#[test]
fn fixed_host_loads_later_compiled_unknown_component_and_calls_lua_both_directions() {
    let host = std::env::current_exe().unwrap();
    let before = Sha256::digest(std::fs::read(&host).unwrap());
    let temp = tempfile::tempdir().unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    std::fs::write(
        temp.path().join("Cargo.toml"),
        format!(
            r#"[package]
name="late_native_fixture"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="module.rs"
[dependencies]
composition_native={{path={:?}}}
composition_compat={{path={:?}}}
[profile.dev]
debug=0
incremental=false
"#,
            root.join("compat-native"),
            root.join("compat")
        ),
    )
    .unwrap();
    std::fs::write(
        temp.path().join("module.rs"),
        include_str!("fixtures/module.rs"),
    )
    .unwrap();
    let output = std::process::Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(temp.path().join("Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        before,
        Sha256::digest(std::fs::read(host).unwrap()),
        "宿主二进制被重编译"
    );
    let path = root.join("target/debug").join(format!(
        "{}late_native_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let automatic = temp.path().join("automatic");
    std::fs::create_dir(&automatic).unwrap();
    let manifest = std::fs::read_to_string(temp.path().join("Cargo.toml"))
        .unwrap()
        .replace("late_native_fixture", "late_automatic_fixture");
    std::fs::write(automatic.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(
        automatic.join("module.rs"),
        include_str!("fixtures/portable.rs"),
    )
    .unwrap();
    let output = std::process::Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(automatic.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        before,
        Sha256::digest(std::fs::read(std::env::current_exe().unwrap()).unwrap())
    );
    let automatic_path = root.join("target/debug").join(format!(
        "{}late_automatic_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let library = unsafe { NativeLibrary::open(&path) }.unwrap();
            let interfaces = Interfaces::default();
            let name = interfaces
                .declare_contract(library.contract().clone())
                .unwrap();
            interfaces.declare("lua.proxy/v1").unwrap();
            let ex = LocalExecutor::new();
            let automatic_library=unsafe{NativeLibrary::open(automatic_path)}.unwrap();
            let automatic_name=interfaces.declare_contract(automatic_library.contract().clone()).unwrap();
            let mut loader = Loader::new(ex.clone(), interfaces);
            loader.backend("automatic",automatic_library.clone()).unwrap();
            loader.backend("native-dynamic", library.clone()).unwrap();
            loader.backend("lua", composition_lua::LuaJit).unwrap();
            let rt = Runtime::new_local();
            let mut automatic_definition=definition("automatic-provider",vec![],vec![automatic_name.clone()]);automatic_definition.backend="automatic".into();rt.insert(loader.load(automatic_definition).unwrap(),View::default()).await.unwrap();
            let provider = rt
                .insert(
                    loader
                        .load(definition("late-module", vec![], vec![name.clone()]))
                        .unwrap(),
                    View::default(),
                )
                .await
                .unwrap();
            let script = r#"return function(ctx)
            local automatic=ctx:require('late.automatic/v1')
            local record=ctx:record('late_automatic_fixture::NeverSeenByHost',{label='before-callback',sequence=ctx:integer('18446744073709551615',false)})
            local relayed=automatic:relay(function(value) value.label='typed-native-callback';return value end,record)
            assert(relayed.label=='typed-native-callback' and tostring(relayed.sequence)=='18446744073709551615')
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
            let mut lua = definition("lua", vec![name.clone(),automatic_name.clone()], vec!["lua.proxy/v1".into()]);
            lua.backend = "lua".into();
            lua.source = script.into();
            let lua_id = rt
                .insert(loader.load(lua).unwrap(), View::default())
                .await
                .unwrap();
            let saved = Rc::new(RefCell::new(None));
            let save = saved.clone();
            let n = name.clone();
            let client = loader
                .native(
                    definition("client", vec![name.clone(), "lua.proxy/v1".into()], vec![]),
                    move |ctx, _| {
                        let save = save.clone();
                        let name = n.clone();
                        Box::pin(async move {
                            let value = ctx
                                .call(
                                    "lua.proxy/v1",
                                    Value::Record {
                                        type_name: "LateRequest".into(),
                                        fields: BTreeMap::from([
                                            ("text".into(), Value::String("new module".into())),
                                            ("number".into(), Value::Unsigned(u64::MAX)),
                                        ]),
                                    },
                                )
                                .await?;
                            let object = ctx.require_object(&name).await?;
                            let acquired = object.invoke(&ctx, "acquire", vec![]).await?;
                            *save.borrow_mut() = Some((ctx, object, value, acquired));
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            let client_id = rt.insert(client, View::default()).await.unwrap();
            let status = rt.settle().await.unwrap();
            assert_eq!(status.get(provider).unwrap().state, FiberState::Active);
            assert_eq!(status.get(lua_id).unwrap().state, FiberState::Active);
            assert_eq!(
                status.get(client_id).unwrap().state,
                FiberState::Active,
                "{:?}",
                status.get(client_id)
            );
            let (ctx, object, value, acquired) = saved.borrow().clone().unwrap();
            let Value::Object(fresh)=object.invoke(&ctx,"make",vec![Value::String("runtime-created".into())]).await.unwrap()else{panic!("expected runtime-created object");};assert_eq!(fresh.invoke(&ctx,"get",vec![]).await.unwrap().string().unwrap(),"runtime-created");drop(fresh);
            assert!(matches!(object.invoke(&ctx,"bad_output",vec![]).await,Err(Error::InvalidValue{..})),"输出失败仍必须保留模块逆操作");
            assert_eq!(object.invoke(&ctx,"deferred",vec![]).await.unwrap().string().unwrap(),"async-complete");
            let auto=automatic_library.object(&ex,ctx.clone()).unwrap();let type_name=automatic_library.contract().types.keys().next().unwrap().clone();
            let automatic_value=Value::Record{type_name,fields:BTreeMap::from([("label".into(),Value::String("automatic".into())),("sequence".into(),Value::Unsigned(u64::MAX))])};
            assert!(matches!(auto.invoke(&ctx,"echo",vec![automatic_value]).await.unwrap(),Value::Record{fields,..} if matches!(fields["sequence"],Value::Unsigned(u64::MAX))));
            assert_eq!(value.string().unwrap(), "Lua:new module");
            assert!(matches!(acquired, Value::Unsigned(1)));
            assert!(library.clone().try_close().is_err(), "活对象不能卸载库");
            let root = object.invoke(&ctx, "root", vec![]).await.unwrap();
            assert!(matches!(root, Value::Object(_)));
            rt.retire(client_id).await.unwrap();
            rt.settle().await.unwrap();
            let inspect = Rc::new(RefCell::new(None));
            let slot = inspect.clone();
            let n = name.clone();
            rt.insert(
                loader
                    .native(definition("inspect", vec![name], vec![]), move |ctx, _| {
                        let slot = slot.clone();
                        let n = n.clone();
                        Box::pin(async move {
                            let object = ctx.require_object(&n).await?;
                            *slot.borrow_mut() = Some(object.invoke(&ctx, "count", vec![]).await?);
                            Ok(Effect::read(Value::Null))
                        })
                    })
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
            rt.settle().await.unwrap();
            assert!(matches!(*inspect.borrow(), Some(Value::Unsigned(0))));
            let independent=Rc::new(RefCell::new(None));let slot=independent.clone();rt.insert(loader.native(definition("independent",vec![],vec![]),move|ctx,_|{let slot=slot.clone();Box::pin(async move{*slot.borrow_mut()=Some(ctx);Ok(Effect::read(Value::Null))})}).unwrap(),View::default()).await.unwrap();rt.settle().await.unwrap();let independent=independent.borrow().clone().unwrap();
            rt.retire(provider).await.unwrap();
            rt.settle().await.unwrap();
            assert!(matches!(
                object.invoke(&independent, "count", vec![]).await,
                Err(Error::Core(composition_core::Error::StaleActivation))
            ));
            let replacement=rt.revise(provider,loader.load(definition("replacement",vec![],vec!["late.service/v1".into()])).unwrap(),View::default()).await.unwrap();let status=rt.settle().await.unwrap();assert_eq!(status.get(replacement).unwrap().state,FiberState::Active);assert!(library.live_instances()>=2,"旧句柄仍存在时旧实例必须继续保留代码");
            assert!(matches!(object.invoke(&independent,"count",vec![]).await,Err(Error::Core(composition_core::Error::StaleActivation))));
            rt.shutdown().await.unwrap();
            drop(root);
            drop(auto);
            drop(object);
            saved.borrow_mut().take();
            drop(loader);
            ex.close().await.unwrap();
            assert_eq!(library.live_instances(), 0);
            assert_eq!(automatic_library.live_instances(),0);assert!(automatic_library.try_close().is_ok());
            assert!(library.try_close().is_ok());
            let faulty=unsafe{NativeLibrary::open(&path)}.unwrap();let faulty_executor=LocalExecutor::new();let faulty_loader=Loader::new(faulty_executor.clone(),Interfaces::default());let faulty_runtime=Runtime::new_local();let module=faulty.clone();let local=faulty_executor.clone();
            faulty_runtime.insert(faulty_loader.native(definition("faulty-cleanup",vec![],vec![]),move|ctx,_|{let module=module.clone();let local=local.clone();Box::pin(async move{let object=module.object(&local,ctx.clone())?;object.invoke(&ctx,"cleanup_fail",vec![]).await?;Ok(Effect::read(Value::Null))})}).unwrap(),View::default()).await.unwrap();faulty_runtime.settle().await.unwrap();
            assert!(matches!(faulty_runtime.shutdown().await,Err(composition_core::Error::Faulted(_))));assert!(matches!(faulty_executor.close().await,Err(Error::ResidualEffects(_))));assert!(faulty.live_instances()>0);assert!(faulty.try_close().is_err(),"失败逆操作不能触发库卸载");
        }));
}
