//! 冻结数据由 0376d3ac 独立工作区的真实 example 导出，绝非当前类型快照。
//! 来源：/tmp/magumu-agent-refactor-protocol-baseline-20261203。
//! 导出源码：tui/tests/fixtures/tool_presenter_baseline_export.rs。
use composition_compat::{
    ComponentValue, Contract, InterfaceId, Method, Shape,
};
use std::collections::BTreeMap;

const BASELINE: &str =
    include_str!("../../tui/tests/fixtures/tool_presenter_v2_0376d3ac.json");
const REVISION: &str = "0376d3aca51a0c446d4c21e64e293460d5b9131c";

pub(super) fn assert_frozen(name: &str, actual: Contract) {
    let fixture: serde_json::Value = serde_json::from_str(BASELINE).unwrap();
    assert_eq!(fixture["source_revision"], REVISION);
    let frozen: Contract =
        serde_json::from_value(fixture[name]["contract"].clone()).unwrap();
    let fingerprint = fixture[name]["fingerprint"].as_str().unwrap();
    // 同时校验冻结文件内部一致性及当前实际合同，覆盖全部递归类型。
    assert_eq!(frozen.fingerprint().unwrap(), fingerprint, "{name}");
    assert_eq!(actual, frozen, "{name} 完整合同发生漂移");
    assert_eq!(actual.fingerprint().unwrap(), fingerprint, "{name}");
}

// 与基线导出器相同的标准载荷封装；所有 Shape 与 types 来自待测真实 DTO。
// 预期值始终来自固定 JSON，绝无运行时生成预期合同。
pub(super) fn payload<T: ComponentValue>(name: &str) -> Contract {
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
