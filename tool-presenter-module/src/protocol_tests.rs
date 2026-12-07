//! 正式动态入口的实际组件和 DTO 直接对照稳定修订冻结数据。
use super::presenter::ToolPresenterInputs;
use super::wire::{Registration, Request};
use super::{
    ToolPresenter,
    baseline_tests::{assert_frozen, payload},
};
use composition_compat::ExportObject;

#[test]
fn module_preserves_full_0376d3ac_contract_request_inputs_and_registration() {
    assert_frozen("module", ToolPresenter::contract());
    assert_frozen(
        "request",
        payload::<Request>("tool_presenter_request_snapshot"),
    );
    assert_frozen(
        "module_inputs",
        payload::<ToolPresenterInputs>("assembly_input"),
    );
    assert_frozen(
        "registration",
        payload::<Registration>("tool_presenter_registration_snapshot"),
    );
}
