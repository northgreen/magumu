//! 组件管理命令只由宿主注册，公开命令目录不提供执行它们的权限
use super::*;
pub(super) fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "app".into(),
            name: "component_commands".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "ready".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    }
}
impl Manager {
    pub async fn install_commands(&self, parent: &GuestContext) -> Result<()> {
        self.application.provide_in(parent,contract(),vec![INTERFACE.into(),next_tui::components::command_registry::INTERFACE.into()],move|owner,executor|Box::pin(async move{
        let manager=owner.require_object(INTERFACE).await?;let registry=owner.require_object(next_tui::components::command_registry::INTERFACE).await?;let callback=Object::export(&executor,owner.clone(),next_tui::components::command_registry::handler_contract(),move|context,_,mut args|{let manager=manager.clone();Box::pin(async move{
            let Wire::String(input)=args.remove(0)else{unreachable!()};let request:next_tui::components::command_registry::Invocation=serde_json::from_str(&input).map_err(foreign)?;let mut words=request.text.splitn(2,char::is_whitespace);let method=match words.next().unwrap_or(""){"/component-load"=>"load","/component-reload"=>"reload","/component-unload"=>"unload","/components"=>"list","/provider-load"=>"provider-load",_=>return Err(foreign("未知组件管理命令"))};let argument=words.next().unwrap_or("").trim();if method!="list"&&argument.is_empty(){return Err(foreign("组件管理命令缺少参数"));}let Wire::String(output)=manager.invoke(&context,method,vec![Wire::String(argument.into())]).await?else{return Err(foreign("组件管理器返回错误类型"));};let result:Result<String>=serde_json::from_str(&output).map_err(foreign)?;Ok(Effect::read(Wire::String(match result{Ok(message)=>message,Err(error)=>error.to_string()})))
        })})?;
        for(name,usage,description)in [("/component-load","清单.json","加载或替换可信组件"),("/component-reload","名称","重新加载组件实现"),("/component-unload","名称","退役组件并保留用户数据"),("/components","","查看组件及原生代码租约"),("/provider-load","Provider.json","加载Provider及其模型")]{let spec=next_tui::SlashCommand{name:name.into(),usage:usage.into(),description:description.into(),shortcut:None,generation:0};registry.invoke(&owner,"register",vec![Wire::String(serde_json::to_string(&spec).map_err(foreign)?),Wire::Object(callback.clone())]).await?;}
        Object::export(&executor,owner,contract(),move|_,_,_|Box::pin(async{Ok(Effect::read(Wire::Null))}))
    })).await.map_err(bridge)?;
        Ok(())
    }
}
