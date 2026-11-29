//! User prompt presets: metadata discovery shares Skills' bounded trusted walker.
pub mod commands;
mod messages;
pub mod service;
use super::{ProjectScope, SourceError, SourceErrorKind, SourceResult};
use composition_compat::ComponentValue;
use serde::Deserialize;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, ComponentValue)]
#[component_value(name = "app.prompt_parameter", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.prompt_metadata", version = 1)]
pub struct Metadata {
    pub name: String,
    pub description: String,
    pub location: String,
    pub parameters: Vec<Parameter>,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.prompt_snapshot", version = 1)]
pub struct Snapshot {
    pub generation: u64,
    pub prompts: Vec<Metadata>,
    pub conflicts: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    name: String,
    description: String,
    #[serde(default)]
    parameters: Vec<Parameter>,
}
#[derive(Clone)]
pub struct Catalog {
    global: PathBuf,
    project: ProjectScope,
    current: Rc<RefCell<Published>>,
}
struct Published {
    trusted: bool,
    snapshot: Snapshot,
    global: Snapshot,
}
impl Catalog {
    pub fn open(global: PathBuf, project: ProjectScope) -> SourceResult<Self> {
        let empty = || Snapshot {
            generation: 0,
            prompts: vec![],
            conflicts: vec![],
        };
        let catalog = Self {
            global,
            project: project.clone(),
            current: Rc::new(RefCell::new(Published {
                trusted: project.trusted,
                snapshot: empty(),
                global: empty(),
            })),
        };
        catalog.reload()?;
        Ok(catalog)
    }
    pub fn snapshot(&self) -> Snapshot {
        self.current.borrow().snapshot.clone()
    }
    pub fn snapshot_for(&self, workspace: &Path) -> SourceResult<Snapshot> {
        let project = ProjectScope::discover(workspace, workspace, false)?;
        let current = self.current.borrow();
        Ok(if project.root == self.project.root {
            current.snapshot.clone()
        } else {
            current.global.clone()
        })
    }
    pub fn reload(&self) -> SourceResult<Snapshot> {
        let current = self.current.borrow();
        let generation = current
            .snapshot
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid(&self.global))?;
        let trusted = current.trusted;
        drop(current);
        let snapshot = self.discover(generation, trusted)?;
        let global = self.discover(generation, false)?;
        *self.current.borrow_mut() = Published {
            trusted,
            snapshot: snapshot.clone(),
            global,
        };
        Ok(snapshot)
    }
    pub fn revoke_project(&self) {
        let mut current = self.current.borrow_mut();
        current.trusted = false;
        let generation = current.snapshot.generation.saturating_add(1);
        current.snapshot = current.global.clone();
        current.snapshot.generation = generation;
        current.global.generation = generation;
    }
    fn roots(&self, trusted: bool) -> Vec<(PathBuf, PathBuf)> {
        let mut roots = vec![(self.global.join("prompts"), self.global.clone())];
        if trusted {
            roots.push((
                self.project.root.join(".magumu/prompts"),
                self.project.root.clone(),
            ));
        }
        roots
    }
    fn discover(&self, generation: u64, trusted: bool) -> SourceResult<Snapshot> {
        let mut prompts: Vec<Metadata> = vec![];
        let mut conflicts = vec![];
        let mut budget = 4096;
        let mut seen = BTreeSet::new();
        for (root, anchor) in self.roots(trusted) {
            if root.symlink_metadata().is_ok() {
                super::files::trusted_path(&root, &anchor)?;
            }
            for path in super::skills::document::discover_documents(&root, &mut budget, true)? {
                let (header, canonical) = super::skills::document::frontmatter(&path, &root)?;
                if !seen.insert(canonical.clone()) {
                    continue;
                }
                let metadata = parse(&header, &canonical)?.0;
                if let Some(winner) = prompts.iter().find(|p| p.name == metadata.name) {
                    conflicts.push(format!(
                        "{}: {} <- {}",
                        metadata.name, winner.location, metadata.location
                    ));
                    continue;
                }
                if prompts.len() >= 256 {
                    return Err(SourceError::new(SourceErrorKind::TooLarge, &root));
                }
                prompts.push(metadata);
            }
        }
        prompts.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Snapshot {
            generation,
            prompts,
            conflicts,
        })
    }
    pub fn expand_for(
        &self,
        workspace: &Path,
        name: &str,
        generation: u64,
        args: &str,
    ) -> magumu_agent::Result<String> {
        let visible = self.snapshot_for(workspace).map_err(source_error)?;
        if visible.generation != generation {
            return Err(magumu_agent::Error::InvalidTransition(
                "提示词目录已重载，候选失效".into(),
            ));
        }
        let metadata = visible
            .prompts
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| magumu_agent::Error::Unknown(format!("prompt:{name}")))?;
        let path = Path::new(&metadata.location);
        let roots = self.roots(self.current.borrow().trusted);
        let root = roots
            .iter()
            .filter_map(|(r, _)| r.canonicalize().ok())
            .find(|r| path.starts_with(r))
            .ok_or_else(|| {
                source_error(SourceError::new(SourceErrorKind::OutsideTrustedRoot, path))
            })?;
        let (text, canonical) = super::files::read_text(path, &root).map_err(source_error)?;
        let (actual, body) = parse(&text, &canonical).map_err(source_error)?;
        if &actual != metadata {
            return Err(magumu_agent::Error::InvalidTransition(
                "提示词元数据已变化，请重载".into(),
            ));
        }
        let tokens = magumu_tui::command_syntax::tokenize(args);
        if tokens.len() > metadata.parameters.len()
            || tokens
                .iter()
                .any(|t| t.quote != magumu_tui::command_syntax::Quote::None)
        {
            return Err(magumu_agent::Error::InvalidArguments(
                "提示词参数数量错误或引号未闭合".into(),
            ));
        }
        let mut values = BTreeMap::new();
        for (index, parameter) in metadata.parameters.iter().enumerate() {
            let value = tokens
                .get(index)
                .map(|t| t.value.clone())
                .or_else(|| parameter.default.clone())
                .ok_or_else(|| {
                    magumu_agent::Error::InvalidArguments(format!(
                        "提示词缺少参数：{}",
                        parameter.name
                    ))
                })?;
            values.insert(parameter.name.as_str(), value);
        }
        expand_template(body, &values)
    }
}
fn parse<'a>(text: &'a str, path: &Path) -> SourceResult<(Metadata, &'a str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(invalid(path));
    }
    let start = text.find('\n').ok_or_else(|| invalid(path))? + 1;
    let mut offset = start;
    for line in lines {
        if offset > 16 * 1024 {
            return Err(invalid(path));
        }
        if line.trim_end() == "---" {
            let header: Header =
                serde_yaml::from_str(&text[start..offset]).map_err(|_| invalid(path))?;
            let description = header
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !identifier(&header.name)
                || description.is_empty()
                || description.len() > 512
                || description.chars().any(char::is_control)
                || header.parameters.len() > 32
            {
                return Err(invalid(path));
            }
            let mut seen = BTreeSet::new();
            let mut optional = false;
            for parameter in &header.parameters {
                if !identifier(&parameter.name)
                    || !seen.insert(&parameter.name)
                    || parameter.description.len() > 512
                    || parameter.description.chars().any(char::is_control)
                    || parameter.default.as_ref().is_some_and(|s| s.len() > 4096)
                    || optional && parameter.default.is_none()
                {
                    return Err(invalid(path));
                }
                optional |= parameter.default.is_some();
            }
            let location = path
                .to_str()
                .filter(|p| !p.chars().any(char::is_control))
                .ok_or_else(|| invalid(path))?
                .into();
            return Ok((
                Metadata {
                    name: header.name,
                    description,
                    location,
                    parameters: header.parameters,
                },
                &text[offset + line.len()..],
            ));
        }
        offset += line.len();
    }
    Err(invalid(path))
}
fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
fn invalid(path: &Path) -> SourceError {
    SourceError::new(SourceErrorKind::InvalidFrontmatter, path)
}
fn source_error(error: SourceError) -> magumu_agent::Error {
    super::service::SourceFailure::from(error).into_agent_error()
}
/// Single pass: substituted values are literal data, never reparsed as templates.
pub fn expand_template(
    body: &str,
    values: &BTreeMap<&str, String>,
) -> magumu_agent::Result<String> {
    let mut output = String::with_capacity(body.len());
    let mut rest = body;
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix("{{{{") {
            output.push_str("{{");
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("}}}}") {
            output.push_str("}}");
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("{{") {
            let end = tail
                .find("}}")
                .ok_or_else(|| magumu_agent::Error::InvalidArguments("模板占位符未闭合".into()))?;
            let name = &tail[..end];
            let value = values.get(name).ok_or_else(|| {
                magumu_agent::Error::InvalidArguments(format!("模板参数未声明：{name}"))
            })?;
            output.push_str(value);
            rest = &tail[end + 2..];
        } else {
            let character = rest.chars().next().unwrap();
            output.push(character);
            rest = &rest[character.len_utf8()..];
        }
        if output.len() > 2 * 1024 * 1024 {
            return Err(magumu_agent::Error::InvalidArguments(
                "展开提示词超过2MiB".into(),
            ));
        }
    }
    Ok(output)
}
