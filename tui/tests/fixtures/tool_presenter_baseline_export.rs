//! 仅在稳定基线 0376d3ac 的 syntax-engine example 中运行。
//! 本导出器直接调用基线组件和 DTO；严禁在迁移后的工作树生成冻结值。
//! 输入指纹复用 composition::assembly_input/v1 的标准合同封装。
use composition_compat::{
    ComponentValue, Contract, ExportObject, InterfaceId, Method, Shape,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const REVISION: &str = "0376d3aca51a0c446d4c21e64e293460d5b9131c";

fn payload<T: ComponentValue>(name: &str) -> Contract {
    let mut types = BTreeMap::new();
    let shape = T::shape(&mut types);
    Contract {
        interface: InterfaceId {
            namespace: "composition".into(),
            name: name.into(),
            major: 1,
        },
        types,
        methods: BTreeMap::from([(
            "inputs".into(),
            Method {
                arguments: vec![shape],
                output: Shape::Null,
            },
        )]),
    }
}

fn frozen(contract: Contract) -> Value {
    let fingerprint = contract.fingerprint().expect("基线合同必须有效");
    json!({"contract": contract, "fingerprint": fingerprint})
}

fn main() {
    // 三份递归 Shape 均由基线真实 DTO 生成，包含全部业务错误及文档类型。
    let presenter = magumu_tool_presenter::ToolPresenter::contract();
    let module = magumu_syntax_engine::presenter::ToolPresenter::contract();
    assert_eq!(presenter.interface.key(), "ui.tool_presenter/v2");
    assert!(presenter.types.contains_key("agent.tool_execution/v1"));
    assert!(presenter.types.contains_key("agent.error/v8"));
    assert!(!presenter.types.contains_key("ui.execution_view/v1"));
    assert_eq!(presenter, module, "基线宿主与正式模块合同须相同");
    let inputs =
        payload::<magumu_tool_presenter::ToolPresenterInputs>("assembly_input");
    let module_inputs = payload::<
        magumu_syntax_engine::presenter::ToolPresenterInputs,
    >("assembly_input");
    assert_eq!(inputs, module_inputs, "基线组件输入须相同");
    let output = json!({
        "source_revision": REVISION,
        "presenter": frozen(presenter),
        "module": frozen(module),
        "request": frozen(payload::<magumu_tool_presenter::Request>(
            "tool_presenter_request_snapshot",
        )),
        "inputs": frozen(inputs),
        "module_inputs": frozen(module_inputs),
        "registration": frozen(payload::<
            magumu_tool_presenter::Registration,
        >("tool_presenter_registration_snapshot")),
    });
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
}
