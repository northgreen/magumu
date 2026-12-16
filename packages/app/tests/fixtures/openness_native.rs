//! 外部原生后端：把生产Journal契约编译为真实追加文件策略，不依赖agent crate
use composition_compat::{Contract, Shape, language};
use composition_native::{
    Wire, native_interface,
    sdk::{Host, Module, NativeEffect},
    typed::{NativeResult, NativeValue},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    rc::Rc,
};

struct Backend;
#[native_interface(
    namespace = "composition",
    name = "backend_6a6f75726e616c2d6175646974",
    version = 2
)]
impl Backend {
    pub fn describe(&self) -> NativeResult<language::Description> {
        Ok(language::Description {
            name: "journal-audit".into(),
            limits: BTreeSet::from([language::Capability::NoStdout]),
            options: language::OptionsSchema::Record(BTreeMap::new()),
        })
    }
    pub fn prepare(
        &self,
        host: Host,
        request: language::Prepare,
    ) -> NativeResult<Factory> {
        request.validate().map_err(|error| error.to_string())?;
        let contract: Contract = serde_json::from_str(&request.source)
            .map_err(|error| error.to_string())?;
        contract.validate().map_err(|error| error.to_string())?;
        let factory = host.object(
            language::factory_contract(),
            move |host, _, arguments| {
                let contract = contract.clone();
                Box::pin(instantiate(host, contract, arguments))
            },
        )?;
        Ok(Factory(factory))
    }
}
async fn instantiate(
    host: Host,
    contract: Contract,
    mut args: Vec<Wire>,
) -> NativeResult<NativeEffect> {
    let Some(Wire::Record { mut fields, .. }) = args.pop() else {
        return Err("缺少Instantiate".into());
    };
    let Some(Wire::String(path)) = fields.remove("inputs") else {
        return Err("inputs必须是测试输出文件路径".into());
    };
    let object = host.object(contract, move |_, method, args| {
        let path = path.clone();
        Box::pin(append(path, method, args))
    })?;
    Ok(NativeEffect::read(object))
}
async fn append(
    path: String,
    method: String,
    mut args: Vec<Wire>,
) -> NativeResult<NativeEffect> {
    if method != "append" {
        return Err("未知Journal方法".into());
    }
    let Some(Wire::Variant {
        type_name,
        case,
        value,
    }) = args.pop()
    else {
        return Err("Journal消息基线必须是Option".into());
    };
    let Some(Wire::Record { mut fields, .. }) = args.pop() else {
        return Err("Snapshot必须是名义Record".into());
    };
    let Some(Wire::Unsigned(sequence)) = fields.remove("sequence") else {
        return Err("Snapshot缺少u64 sequence".into());
    };
    if type_name != "Option" {
        return Err("Journal消息基线必须是Option".into());
    }
    match (sequence, case.as_str(), *value) {
        (9, "some", Wire::Map(bases))
            if bases.len() == 1
                && matches!(bases.get("1"), Some(Wire::Unsigned(7))) => {}
        (8 | 10, "none", Wire::Null) => {}
        _ => return Err("Journal消息基线载荷错误".into()),
    }
    // 只有真实fsync确认后才返回成功；示例不把内存计数冒充持久化
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    writeln!(file, "{sequence}").map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    Ok(NativeEffect::read(Wire::Variant {
        type_name: "Result".into(),
        case: "ok".into(),
        value: Box::new(Wire::Null),
    }))
}
struct Factory(Wire);
impl NativeValue for Factory {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Object(language::factory_contract().interface)
    }
    fn from_wire(_: Wire) -> NativeResult<Self> {
        Err("工厂只允许导出".into())
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(self.0)
    }
}
fn module() -> Module {
    Module::from_native(Rc::new(Backend))
}
composition_native::export_module!(module);
