use composition_compat::{Definition, Loader};
use next_agent::*;
use next_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
struct Sample;
impl Tool for Sample {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async { Ok(json!({"marker":"RAW_ONLY","count":42})) })
    }
}
async fn refresh(desktop: &DesktopSession, client: &Client) -> String {
    desktop
        .dispatch(InputAction::Snapshot(Box::new(
            client.snapshot().await.unwrap(),
        )))
        .await
        .unwrap();
    desktop
        .dispatch(InputAction::Prepare {
            width: 110,
            height: 35,
        })
        .await
        .unwrap();
    desktop
        .inspect()
        .await
        .unwrap()
        .buffers
        .iter()
        .map(|buffer| buffer.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}
async fn compile_presenter(
    directory: &std::path::Path,
    spec: &ToolSpec,
    version: &str,
) -> std::path::PathBuf {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    let directory = directory.to_owned();
    let registration =
        serde_json::to_string(&next_tui::components::tool_presenters::Registration {
            tool: spec.name.clone(),
            generation: spec.generation,
        })
        .unwrap();
    let source = include_str!("fixtures/tool_presenter.rs")
        .replace("REGISTRATION_JSON", &registration)
        .replace("NATIVE_DISPLAY_VERSION", version);
    tokio::task::spawn_blocking(move || {
        let manifest = format!(
            r#"[package]
name="late_tool_presenter"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="module.rs"
[dependencies]
composition_native={{path={:?}}}
composition_compat={{path={:?}}}
serde_json="1"
[profile.dev]
debug=0
incremental=false
"#,
            root.join("compat-native"),
            root.join("compat")
        );
        std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
        std::fs::write(directory.join("module.rs"), source).unwrap();
        let output = std::process::Command::new("cargo")
            .args(["build", "--offline", "--manifest-path"])
            .arg(directory.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(root.join("target"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        root.join("target/debug").join(format!(
            "{}late_tool_presenter{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn lua_presenter_changes_only_ui_and_unload_restores_default_output() {
    tokio::task::LocalSet::new().run_until(async{
        let app=Application::new();
        let tools=Tools::in_application(app.clone());
        let _registration=tools.register(ToolSpec{name:"sample.read".into(),description:"sample".into(),input:json!({"type":"object"}),output:json!({"type":"object"}),generation:0,permission:Permission::Read,parallel:true},Sample).unwrap();
        let spec=tools.snapshot().into_iter().next().unwrap();
        let mut config=Config::demo();
        config.roles.iter_mut().find(|role|role.name=="reviewer").unwrap().tools.push(spec.name.clone());
        let model=Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
            Ok(vec![ModelEvent::Call(ToolCall{id:"sample-call".into(),name:spec.name.clone(),arguments:json!({})}),ModelEvent::Finished]),
            Ok(vec![ModelEvent::Text("done".into()),ModelEvent::Finished]),
        ])))) as Rc<dyn Model>;
        let client=start_in_application(app.clone(),config,BTreeMap::from([("demo".into(),model)]),tools,Journal::memory(),Snapshot::default()).unwrap();
        let dir=tempfile::tempdir().unwrap();
        let agent=client.command(Command::CreateAgent{name:"presenter".into(),role:"reviewer".into(),model:"demo".into(),workspace:dir.path().into()}).await.unwrap();
        let desktop=DesktopSession::mount(&client,Bindings::default()).await.unwrap();
        let interface=next_tui::components::tool_presenters::bindings::interface(&spec);
        let mut loader=Loader::new(app.executor(),app.interfaces());
        loader.backend("lua",composition_lua::LuaJit).unwrap();
        let source=format!(r#"return function(ctx)
            local registry=ctx:require('ui.tool_presenters/v1')
            local tool=ctx:require('{interface}')
            local handler=ctx:object(ctx:describe('ui.tool_presenter/v1'),{{project=function(args)
                local request=ctx:json_decode(args[1])
                assert(request.version==1 and (request.mode=='compact' or request.mode=='detail'))
                local label=request.mode=='detail' and 'READABLE_DETAIL_42' or 'READABLE_COUNT_42'
                return ctx:json_encode({{lines={{{{spans={{{{text=label}}}}}}}}}})
            end}})
            registry:register(ctx:json_encode({{tool='sample.read',generation={generation}}}),tool,handler)
        end"#,generation=spec.generation);
        let component=app.mount(loader.load(Definition{name:"lua.tool-presenter".into(),backend:"lua".into(),source,inject:vec!["ui.tool_presenters/v1".into(),interface],provide:vec![]}).unwrap(),composition_core::View::default()).await.unwrap();
        let task=client.command(Command::CreateTask{title:"display".into(),acceptance:"raw preserved".into(),parent:None,dependencies:vec![]}).await.unwrap();
        client.command(Command::Assign{task,agent,revision:0}).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5),async{
            loop{let snapshot=client.snapshot().await.unwrap();if snapshot.runs.values().any(|run|run.state==RunState::Completed){break;}tokio::task::yield_now().await;}
        }).await.unwrap();
        let snapshot=client.snapshot().await.unwrap();
        assert_eq!(snapshot.tools[0].output,Some(json!({"marker":"RAW_ONLY","count":42})));
        assert_eq!(snapshot.tools[0].tool_generation,spec.generation);
        assert!(snapshot.sessions.values().flat_map(|session|&session.messages).any(|message|message.role=="tool"&&message.content.contains("RAW_ONLY")));
        let text=refresh(&desktop,&client).await;
        assert!(text.contains("READABLE_COUNT_42"),"{text}");
        assert!(!text.contains("RAW_ONLY"),"custom UI should replace JSON preview: {text}");
        desktop.dispatch(InputAction::Invoke{action:"ui.tool.details".into(),args:json!({"run":snapshot.tools[0].run,"call":"sample-call"})}).await.unwrap();
        let detail=refresh(&desktop,&client).await;
        assert!(detail.contains("READABLE_DETAIL_42")&&detail.contains("RAW_ONLY"),"detail must keep the complete raw result: {detail}");
        desktop.dispatch(InputAction::Key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc))).await.unwrap();
        app.retire(component).await.unwrap();
        let text=refresh(&desktop,&client).await;
        assert!(!text.contains("READABLE_COUNT_42"));
        assert!(text.contains("RAW_ONLY"));
        // 坏展示器只触发UI回退，不能改变工具结果或再次调用工具
        let broken=app.mount(loader.load(Definition{
            name:"broken.presenter".into(),backend:"lua".into(),
            source:format!(r#"return function(ctx)
                local registry=ctx:require('ui.tool_presenters/v1')
                local tool=ctx:require('{interface}')
                local fake=ctx:object(ctx:describe('{interface}'),{{describe=function() return '' end}})
                local handler=ctx:object(ctx:describe('ui.tool_presenter/v1'),{{project=function() return '{{"unknown":true}}' end}})
                local descriptor=ctx:json_encode({{tool='sample.read',generation={generation}}})
                assert(not pcall(function()registry:register(descriptor,fake,handler)end),'伪造工具对象不能抢注')
                registry:register(descriptor,tool,handler)
            end"#,interface=next_tui::components::tool_presenters::bindings::interface(&spec),generation=spec.generation),
            inject:vec!["ui.tool_presenters/v1".into(),next_tui::components::tool_presenters::bindings::interface(&spec)],provide:vec![],
        }).unwrap(),composition_core::View::default()).await.unwrap();
        let text=refresh(&desktop,&client).await;
        assert!(text.contains("RAW_ONLY")&&text.contains("展示回退"),"{text}");
        assert_eq!(client.snapshot().await.unwrap().tools.len(),1);
        app.retire(broken).await.unwrap();
        let interface=next_tui::components::tool_presenters::bindings::interface(&spec);
        let scope=app.scope_root("test.slow-presenter",vec!["ui.tool_presenters/v1".into(),interface.clone()]).await.unwrap();
        let count=Rc::new(std::cell::Cell::new(0));
        let called=count.clone();
        let handler=composition_compat::Object::export(&app.executor(),scope.context(),next_tui::components::tool_presenters::presenter_contract(),move|_,_,_|{
            called.set(called.get()+1);
            Box::pin(async{
                tokio::time::sleep(Duration::from_millis(150)).await;
                Ok(composition_compat::Effect::read(composition_compat::Value::String("{\"lines\":[{\"spans\":[{\"text\":\"LATE_RESULT\"}]}]}".into())))
            })
        }).unwrap();
        let registry=scope.require("ui.tool_presenters/v1").await.unwrap();
        let tool=scope.require(&interface).await.unwrap();
        scope.call(&registry,"register",vec![composition_compat::Value::String(serde_json::to_string(&next_tui::components::tool_presenters::Registration{tool:spec.name.clone(),generation:spec.generation}).unwrap()),composition_compat::Value::Object(tool),composition_compat::Value::Object(handler)]).await.unwrap();
        let text=refresh(&desktop,&client).await;
        assert!(text.contains("RAW_ONLY")&&text.contains("100ms"),"{text}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let text=refresh(&desktop,&client).await;
        assert!(!text.contains("LATE_RESULT"));
        assert_eq!(count.get(),1,"展示失败必须负缓存，不能每次刷新重试");
        scope.close().await.unwrap();
        let binary=std::env::current_exe().unwrap();
        let before=std::fs::read(&binary).unwrap();
        let native=tempfile::tempdir().unwrap();
        for version in ["NATIVE_READABLE_V1","NATIVE_READABLE_V2"]{
            let path=compile_presenter(native.path(),&spec,version).await;
            assert_eq!(before,std::fs::read(&binary).unwrap(),"运行中的宿主不能被重编译");
            // 测试生成的可信模块；ABI对象与代码租约仍走正常宿主加载路径
            let library=unsafe{composition_native::NativeLibrary::open_versioned(path)}.unwrap();
            let scope=app.scope_root("late.native-presenter",vec!["ui.tool_presenters/v1".into(),interface.clone()]).await.unwrap();
            let object=library.object(&app.executor(),scope.context()).unwrap();
            let registry=scope.require("ui.tool_presenters/v1").await.unwrap();
            let tool=scope.require(&interface).await.unwrap();
            scope.call(&object,"activate",vec![composition_compat::Value::Object(registry),composition_compat::Value::Object(tool)]).await.unwrap();
            let text=refresh(&desktop,&client).await;
            assert!(text.contains(version),"{text}");
            let snapshot=client.snapshot().await.unwrap();
            desktop.dispatch(InputAction::Invoke{action:"ui.tool.details".into(),args:json!({"run":snapshot.tools[0].run,"call":"sample-call"})}).await.unwrap();
            let detail=refresh(&desktop,&client).await;
            assert!(detail.contains(&format!("{version} DETAIL"))&&detail.contains("RAW_ONLY"),"{detail}");
            desktop.dispatch(InputAction::Key(crossterm::event::KeyCode::Esc.into())).await.unwrap();
            assert_eq!(client.snapshot().await.unwrap().tools.len(),1,"替换展示器不能重跑工具");
            scope.close().await.unwrap();
            let check=app.scope_root("stale.display-check",vec!["ui.tool_presenters/v1".into(),interface.clone()]).await.unwrap();
            let registry=check.require("ui.tool_presenters/v1").await.unwrap();let tool=check.require(&interface).await.unwrap();
            assert!(check.call(&object,"activate",vec![composition_compat::Value::Object(registry),composition_compat::Value::Object(tool)]).await.is_err());
            check.close().await.unwrap();
            assert!(library.clone().try_close().is_err(),"旧对象仍持有代码租约");
            drop(object);
            tokio::time::timeout(Duration::from_secs(2),async{while library.live_instances()!=0{tokio::task::yield_now().await;}}).await.expect("原生展示器实例必须在端点释放后归零");
            assert!(library.try_close().is_ok());
        }
        desktop.close().await.unwrap();client.shutdown().await.unwrap();app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(),0);
    }).await;
}
