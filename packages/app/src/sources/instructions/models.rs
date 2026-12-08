//! 模型层与来源正文归同一批发布，候选全部成功后才能替换当前值。
use super::*;
use crate::sources::model_prompts::{ModelPrompts, ModelTarget, Selection};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ModelKey {
    workspace: PathBuf,
    alias: String,
    model: String,
}

#[derive(Default)]
pub(super) struct ModelPublication {
    selections: BTreeMap<ModelKey, Selection>,
    bytes: usize,
}

impl ModelPublication {
    pub(super) fn targets(&self) -> Vec<ModelKey> {
        self.selections.keys().cloned().collect()
    }

    pub(super) fn len(&self) -> usize {
        self.selections.len()
    }

    pub(super) fn load(
        catalog: Option<&ModelPrompts>,
        targets: Vec<ModelKey>,
    ) -> SourceResult<Self> {
        let mut next = Self::default();
        let Some(catalog) = catalog else {
            return Ok(next);
        };
        for key in targets {
            let selection =
                catalog.select(&key.workspace, &key.alias, &key.model)?;
            next.insert(key, selection)?;
        }
        Ok(next)
    }

    pub(super) fn select(
        &mut self,
        catalog: &ModelPrompts,
        workspace: &Path,
        target: &ModelTarget,
    ) -> SourceResult<Selection> {
        let key = ModelKey {
            workspace: workspace.to_owned(),
            alias: target.alias.clone(),
            model: target.model.clone(),
        };
        if let Some(selection) = self.selections.get(&key) {
            return Ok(selection.clone());
        }
        let selection =
            catalog.select(workspace, &target.alias, &target.model)?;
        self.insert(key, selection.clone())?;
        Ok(selection)
    }

    fn insert(
        &mut self,
        key: ModelKey,
        selection: Selection,
    ) -> SourceResult<()> {
        let bytes = key.workspace.as_os_str().as_encoded_bytes().len()
            + key.alias.len()
            + key.model.len()
            + selection.section.as_ref().map_or(0, |section| {
                section.text.len() + section.source.len() + section.digest.len()
            })
            + selection
                .sources
                .iter()
                .map(|source| {
                    source.path.len()
                        + source.canonical_path.as_ref().map_or(0, String::len)
                        + source.scope.len()
                        + source.status.len()
                        + source.digest.len()
                })
                .sum::<usize>();
        if self.selections.len() >= 1024
            || self.bytes.saturating_add(bytes) > TOTAL_LIMIT
        {
            return Err(SourceError::new(
                SourceErrorKind::TooLarge,
                &key.workspace,
            ));
        }
        self.bytes += bytes;
        self.selections.insert(key, selection);
        Ok(())
    }
}
