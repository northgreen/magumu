use composition_native::{Wire,Capability,sdk::{Module,NativeEffect}};
use composition_compat::{Contract,InterfaceId,Method,Shape};
use std::{collections::BTreeMap,rc::Rc,cell::Cell};
fn contract()->Contract{Contract{interface:InterfaceId{namespace:"late".into(),name:"service".into(),major:1},types:BTreeMap::from([("LateRequest".into(),Shape::Record(BTreeMap::from([("text".into(),Shape::String),("number".into(),Shape::Integer{signed:false,bits:64})])))]),methods:BTreeMap::from([
    ("echo".into(),Method{arguments:vec![Shape::Ref("LateRequest".into())],output:Shape::Ref("LateRequest".into())}),
    ("callback".into(),Method{arguments:vec![Shape::Callable,Shape::String],output:Shape::String}),
    ("acquire".into(),Method{arguments:vec![],output:Shape::Integer{signed:false,bits:64}}),
    ("count".into(),Method{arguments:vec![],output:Shape::Integer{signed:false,bits:64}}),
    ("bad_output".into(),Method{arguments:vec![],output:Shape::String}),
    ("deferred".into(),Method{arguments:vec![],output:Shape::String}),
    ("cleanup_fail".into(),Method{arguments:vec![],output:Shape::Null}),
    ("make".into(),Method{arguments:vec![Shape::String],output:Shape::Object(InterfaceId{namespace:"late".into(),name:"child".into(),major:1})}),
    ("root".into(),Method{arguments:vec![],output:Shape::Object(InterfaceId{namespace:"late".into(),name:"service".into(),major:1})}),
])}}
fn module()->Module{
    let count=Rc::new(Cell::new(0_u64));Module::new(contract(),move|host,method,mut args|{let count=count.clone();Box::pin(async move{match method.as_str(){
        "echo"=>Ok(NativeEffect::read(args.remove(0))),
        "callback"=>{let Wire::Host(cap)=args.remove(0)else{return Err("callback required".into());};let output=host.call(cap.id,"$call",vec![args.remove(0)]).await?;Ok(NativeEffect::read(output))},
        "count"=>Ok(NativeEffect::read(Wire::Unsigned(count.get()))),
        "acquire"|"bad_output"=>{count.set(count.get()+1);Ok(NativeEffect{value:Ok(Wire::Unsigned(count.get())),undo:Some(Box::new(move|_|Box::pin(async move{count.set(count.get()-1);Ok(Wire::Null)})))})},
        "deferred"=>{let mut polls=0;std::future::poll_fn(move|_|{polls+=1;if polls<3{std::task::Poll::Pending}else{std::task::Poll::Ready(())}}).await;Ok(NativeEffect::read(Wire::String("async-complete".into())))},
        "cleanup_fail"=>Ok(NativeEffect{value:Ok(Wire::Null),undo:Some(Box::new(|_|Box::pin(async{Err("清理失败，必须保留代码".into())})))}),
        "make"=>{let label=args.remove(0);let object=host.object(Contract{interface:InterfaceId{namespace:"late".into(),name:"child".into(),major:1},types:BTreeMap::new(),methods:BTreeMap::from([("get".into(),Method{arguments:vec![],output:Shape::String})])},move|_,_,_|{let label=label.clone();Box::pin(async move{Ok(NativeEffect::read(label))})})?;Ok(NativeEffect::read(object))},
        "root"=>Ok(NativeEffect::read(Wire::Guest(Capability{id:0,contract:Some(contract())}))),_=>Err("unknown method".into())
    }})})
}
composition_native::export_module!(module);
