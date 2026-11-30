//! 固定宿主之后编译的 Role v3 回声模块，共用公开 DTO。
use composition_compat::{ComponentValue, Contract, InterfaceId, Method};
use magumu_agent::{Error, Role};
use std::collections::BTreeMap;

pub fn contract() -> Contract {
    let mut types = BTreeMap::new();
    let shape = Role::shape(&mut types);
    let error = Error::shape(&mut types);
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "role_permissions".into(),
            major: 1,
        },
        types,
        methods: BTreeMap::from([
            (
                "echo".into(),
                Method {
                    arguments: vec![shape.clone()],
                    output: shape,
                },
            ),
            (
                "error".into(),
                Method {
                    arguments: vec![error.clone()],
                    output: error,
                },
            ),
        ]),
    }
}

#[allow(dead_code, reason = "仅晚编译模块使用原生工厂")]
pub fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::new(contract(), invoke)
}

fn invoke(
    _: composition_native::sdk::Host,
    method: String,
    mut arguments: Vec<composition_native::Wire>,
) -> composition_native::sdk::NativeFuture<composition_native::sdk::NativeEffect> {
    use composition_native::typed::NativeValue;
    Box::pin(async move {
        if arguments.len() != 1 {
            return Err("expected one argument".into());
        }
        if method == "error" {
            let error = Error::from_wire(arguments.remove(0))?;
            return Ok(composition_native::sdk::NativeEffect::read(
                error.into_wire()?,
            ));
        }
        if method != "echo" {
            return Err("unknown method".into());
        }
        let role = Role::from_wire(arguments.remove(0))?;
        role.validate().map_err(|_| "invalid role")?;
        Ok(composition_native::sdk::NativeEffect::read(
            role.into_wire()?,
        ))
    })
}
