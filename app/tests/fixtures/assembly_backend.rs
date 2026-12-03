//! 固定宿主启动后独立编译的未知原生Assembly后端，不链接Lua或宿主业务crate
use composition_compat::{Contract, Shape, language};
use composition_native::{
    Wire, native_interface,
    sdk::{Host, Module, NativeEffect},
    typed::{NativeResult, NativeValue},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

struct Backend;
#[native_interface(
    namespace = "composition",
    name = "backend_66697874757265",
    version = 1
)]
impl Backend {
    pub fn describe(&self) -> NativeResult<language::Description> {
        Ok(language::Description {
            name: "fixture".into(),
            limits: BTreeSet::from([language::Capability::NoStdout]),
            options: language::OptionsSchema::Dynamic,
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
            move |host, _, mut arguments| {
                let contract = contract.clone();
                Box::pin(async move {
                    let Wire::Record { mut fields, .. } =
                        arguments.pop().ok_or("missing Instantiate")?
                    else {
                        return Err("Instantiate must be a record".into());
                    };
                    let Wire::String(inputs) =
                        fields.remove("inputs").ok_or("missing inputs")?
                    else {
                        return Err("inputs must be a string".into());
                    };
                    let object =
                        host.object(contract, move |_, method, _| {
                            let inputs = inputs.clone();
                            Box::pin(async move {
                                if method != "get" {
                                    return Err("unknown method".into());
                                }
                                Ok(NativeEffect::read(Wire::String(format!(
                                    "Native:{inputs}"
                                ))))
                            })
                        })?;
                    Ok(NativeEffect::read(object))
                })
            },
        )?;
        Ok(Factory(factory))
    }
}
struct Factory(Wire);
impl NativeValue for Factory {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Object(language::factory_contract().interface)
    }
    fn from_wire(_: Wire) -> NativeResult<Self> {
        Err("factory is export only".into())
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(self.0)
    }
}
fn module() -> Module {
    Module::from_native(Rc::new(Backend))
}
composition_native::export_module!(module);
