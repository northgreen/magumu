//! 独立手写契约锚定双部署前的Echo/Greeter线协议，不用生成结果自证
use composition_compat::{
    Contract, ExportObject, GuestContext, InterfaceId, Method, Result, Shape,
    component_interface,
};
use std::collections::BTreeMap;

struct Echo;
#[component_interface(namespace = "dual_baseline", name = "echo", version = 1)]
impl Echo {
    pub fn echo(&self, text: String, number: u64) -> Result<(String, u64)> {
        Ok((text, number))
    }
}
struct Greeter;
#[component_interface(
    namespace = "dual_baseline",
    name = "greeter",
    version = 1
)]
impl Greeter {
    pub fn greet(&self, _caller: GuestContext, text: String) -> Result<String> {
        Ok(text)
    }
}
struct PortableEcho;
#[component_interface(
    namespace = "dual_baseline",
    name = "echo",
    version = 1,
    portable
)]
impl PortableEcho {
    pub fn echo(&self, text: String, number: u64) -> Result<(String, u64)> {
        Ok((text, number))
    }
}
struct PortableGreeter;
#[component_interface(
    namespace = "dual_baseline",
    name = "greeter",
    version = 1,
    portable
)]
impl PortableGreeter {
    pub fn greet(
        &self,
        _caller: composition_compat::portable::CallContext,
        text: String,
    ) -> Result<composition_compat::portable::CallEffect<String>> {
        Ok(composition_compat::portable::CallEffect::read(text))
    }
}
fn expected(
    name: &str,
    method: &str,
    arguments: Vec<Shape>,
    output: Shape,
) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "dual_baseline".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            method.into(),
            Method { arguments, output },
        )]),
    }
}
#[test]
fn echo_and_greeter_fingerprints_match_independent_protocols() {
    let unsigned = Shape::Integer {
        signed: false,
        bits: 64,
    };
    let echo = expected(
        "echo",
        "echo",
        vec![Shape::String, unsigned.clone()],
        Shape::Tuple(vec![Shape::String, unsigned]),
    );
    let greeter =
        expected("greeter", "greet", vec![Shape::String], Shape::String);
    assert_eq!(
        Echo::contract().fingerprint().unwrap(),
        echo.fingerprint().unwrap()
    );
    assert_eq!(
        Greeter::contract().fingerprint().unwrap(),
        greeter.fingerprint().unwrap()
    );
    assert_eq!(
        PortableEcho::contract().fingerprint().unwrap(),
        echo.fingerprint().unwrap()
    );
    assert_eq!(
        PortableGreeter::contract().fingerprint().unwrap(),
        greeter.fingerprint().unwrap()
    );
    assert_eq!(
        Echo::portable_contract().fingerprint().unwrap(),
        echo.fingerprint().unwrap()
    );
    assert!(
        Greeter::portable_contract().methods.is_empty(),
        "旧数据适配不能被当作完整上下文接口出口"
    );
}
