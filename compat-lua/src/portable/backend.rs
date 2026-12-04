//! 原生语言发现接口：数据DTO直接沿NativeValue转换，能力只在工厂边界委托
use super::{description, error};
use composition_compat::{ComponentValue, Shape, language};
use composition_native::{
    Capability, Wire, native_interface,
    sdk::{Host, Module},
    typed::{NativeResult, NativeValue},
};
use std::{collections::BTreeMap, rc::Rc};

pub(super) struct LanguageBackend;
#[native_interface(
    namespace = "composition",
    name = "backend_6c7561",
    version = 2
)]
impl LanguageBackend {
    /// 返回稳定 DTO 语言描述，不执行源码或构造业务实例
    pub fn describe(&self) -> NativeResult<language::Description> {
        Ok(description())
    }
    /// 检查请求、预算和语法后发布独立工厂；工厂保留源码，不保留临时编译 VM
    /// 请求错误保持可移植分类，语法错误归 Script；顶层求值推迟到 Instantiate
    pub fn prepare(
        &self,
        host: Host,
        request: language::Prepare,
    ) -> NativeResult<Factory> {
        request
            .validate()
            .map_err(composition_native::sdk::encode_error)?;
        description()
            .check(&request)
            .map_err(composition_native::sdk::encode_error)?;
        // 只做语法编译，限制编译器内存；绝不求值顶层代码
        let lua = mlua::Lua::new();
        if let Some(memory) = request.limits.memory_bytes {
            lua.set_memory_limit(memory).map_err(script_error)?;
        }
        lua.load(&request.source)
            .set_name(&request.name)
            .into_function()
            .map_err(script_error)?;
        let wire = host.object(
            language::factory_contract(),
            move |host, _, mut args| {
                let request = request.clone();
                Box::pin(async move {
                    let input = args.pop().ok_or("语言工厂缺少实例化参数")?;
                    let (kernel, inputs) = decode_instance(input)?;
                    super::instantiate(host, kernel, request, inputs).await
                })
            },
        )?;
        Ok(Factory(wire))
    }
}
/// Lua编译失败与业务形状错误分别通过既有原生信封传递。
fn script_error(error: mlua::Error) -> String {
    composition_native::sdk::encode_error(composition_compat::Error::Script(
        error.to_string(),
    ))
}
/// 原生导出对象仍公布固定工厂身份，不能以Dynamic返回值隐藏契约
pub(super) struct Factory(Wire);
impl NativeValue for Factory {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Object(language::factory_contract().interface)
    }
    fn from_wire(_: Wire) -> NativeResult<Self> {
        Err("语言工厂只能由后端签发".into())
    }
    fn into_wire(self) -> NativeResult<Wire> {
        Ok(self.0)
    }
}
/// 能力不经过portable数据解码器；先核对稳定DTO身份，再读取已委托Host能力
fn decode_instance(input: Wire) -> NativeResult<(Capability, Wire)> {
    let Wire::Record {
        type_name,
        mut fields,
    } = input
    else {
        return Err("语言实例参数需结构化Instantiate".into());
    };
    let expected = language::Instantiate {
        kernel: composition_compat::Value::Null,
        inputs: composition_compat::Value::Null,
    }
    .into_value()
    .map_err(error)?;
    let composition_compat::Value::Record {
        type_name: expected,
        ..
    } = expected
    else {
        unreachable!("Instantiate是具名记录")
    };
    if type_name != expected || fields.len() != 2 {
        return Err("语言实例参数身份或字段不匹配".into());
    }
    let inputs = fields.remove("inputs").ok_or("语言实例缺少inputs")?;
    match fields.remove("kernel") {
        Some(Wire::Host(kernel)) if kernel.contract.is_some() => {
            Ok((kernel, inputs))
        }
        _ => Err("语言实例缺少宿主Kernel能力".into()),
    }
}
pub(super) fn module() -> Module {
    Module::from_native(Rc::new(LanguageBackend))
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_native::typed::NativeExport;

    #[test]
    fn native_export_matches_host_contract_without_json_shapes() {
        let native = LanguageBackend::native_contract();
        assert_eq!(
            native.fingerprint().unwrap(),
            language::contract("lua", 2).fingerprint().unwrap()
        );
        let request = language::Prepare {
            name: "typed.lua".into(),
            source: "return function()end".into(),
            options: composition_compat::Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        };
        let wire = NativeValue::into_wire(request).unwrap();
        assert!(matches!(wire, Wire::Record { .. }));
        let request =
            <language::Prepare as NativeValue>::from_wire(wire).unwrap();
        description().check(&request).unwrap();
        assert!(
            <language::Prepare as NativeValue>::from_wire(Wire::String(
                "{}".into()
            ))
            .is_err()
        );
    }
}
