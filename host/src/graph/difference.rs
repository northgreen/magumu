//! 候选差异必须覆盖全子图，不能只显示根节点的提供项
use composition_compat::assembly::AssemblyDefinition;
use std::collections::BTreeSet;

pub(super) fn definition_names(
    definition: &AssemblyDefinition,
) -> (Vec<String>, Vec<String>) {
    let mut pending = vec![definition];
    let mut provides = BTreeSet::new();
    let mut requires = BTreeSet::new();
    while let Some(definition) = pending.pop() {
        provides.extend(definition.provides.iter().map(|c| c.interface.key()));
        requires.extend(
            definition.requires.iter().map(|c| c.target.interface.key()),
        );
        pending
            .extend(definition.children.iter().map(|c| c.definition.as_ref()));
    }
    (
        provides.into_iter().collect(),
        requires.into_iter().collect(),
    )
}
