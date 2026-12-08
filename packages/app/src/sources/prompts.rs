//! 用户提示词预设：元数据发现复用 Skills 的有界可信目录遍历。
pub mod commands;
mod managed;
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
/// 按声明顺序绑定的用户参数；内容作为数据展开，不执行命令。
pub struct Parameter {
    /// 模板占位符名称，同一预设内唯一。
    pub name: String,
    #[serde(default)]
    /// 显示在参数候选和帮助中的用途说明。
    pub description: String,
    #[serde(default)]
    /// 缺少位置参数时使用的字面值；None 表示必填。
    pub default: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.prompt_metadata", version = 1)]
/// 可公开查询的预设元数据，不在目录快照中携带模板正文。
pub struct Metadata {
    /// Slash 调用使用的稳定名称。
    pub name: String,
    /// 命令候选中的用户说明。
    pub description: String,
    /// 已解析的可信模板文件位置。
    pub location: String,
    /// 按调用位置排序的参数声明。
    pub parameters: Vec<Parameter>,
}
#[derive(Clone, Debug, Default, ComponentValue)]
#[component_value(name = "app.prompt_snapshot", version = 1)]
/// 一次冻结的可见预设目录；调用必须携带相同 generation。
pub struct Snapshot {
    /// 重载或撤销项目来源后改变，用于拒绝迟到调用。
    pub generation: u64,
    /// 按名称排序且已完成冲突选择的可见元数据。
    pub prompts: Vec<Metadata>,
    /// 同名来源与获选文件的诊断，正文仍按原顺序选择。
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
/// 全局及单个可信项目的目录权威；其他工作区仅取得全局预设。
pub struct Catalog {
    global: PathBuf,
    project: ProjectScope,
    current: Rc<RefCell<Published>>,
    reader: Option<super::reader::Reader>,
}
struct Published {
    trusted: bool,
    snapshot: Snapshot,
    global: Snapshot,
}
impl Catalog {
    /// 扫描 global/presets 及可信项目目录；无效元数据或越界来源返回错误。
    pub fn open(global: PathBuf, project: ProjectScope) -> SourceResult<Self> {
        let empty = || Snapshot {
            generation: 0,
            prompts: vec![],
            conflicts: vec![],
        };
        let catalog = Self {
            global,
            reader: None,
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
    /// 复制当前目录元数据，不读取模板正文或执行任何预设。
    pub fn snapshot(&self) -> Snapshot {
        self.current.borrow().snapshot.clone()
    }
    /// 按工作区选择项目或全局视图，项目来源不会泄露给其他仓库。
    pub fn snapshot_for(&self, workspace: &Path) -> SourceResult<Snapshot> {
        let project = ProjectScope::discover(workspace, workspace, false)?;
        let current = self.current.borrow();
        Ok(if project.root == self.project.root {
            current.snapshot.clone()
        } else {
            current.global.clone()
        })
    }
    /// 两份候选均扫描成功后原子发布；失败保持旧目录和代次。
    pub fn reload(&self) -> SourceResult<Snapshot> {
        if self.reader.is_some() {
            return Err(SourceError::new(
                SourceErrorKind::ReaderUnavailable,
                &self.global,
            ));
        }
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
    /// 撤销项目预设并推进代次，使旧项目候选无法继续展开。
    pub fn revoke_project(&self) {
        let mut current = self.current.borrow_mut();
        current.trusted = false;
        let generation = current.snapshot.generation.saturating_add(1);
        current.snapshot = current.global.clone();
        current.snapshot.generation = generation;
        current.global.generation = generation;
    }
    fn roots(&self, trusted: bool) -> Vec<(PathBuf, PathBuf)> {
        // 角色模板已使用 prompts；独立目录避免将 system_prompt_file 误作预设。
        let mut roots =
            vec![(self.global.join("presets"), self.global.clone())];
        if trusted {
            roots.push((
                self.project.root.join(".magumu/presets"),
                self.project.root.clone(),
            ));
        }
        roots
    }
    fn discover(
        &self,
        generation: u64,
        trusted: bool,
    ) -> SourceResult<Snapshot> {
        let mut prompts: Vec<Metadata> = vec![];
        let mut conflicts = vec![];
        let mut budget = 4096;
        let mut seen = BTreeSet::new();
        for (root, anchor) in self.roots(trusted) {
            if root.symlink_metadata().is_ok() {
                super::files::trusted_path(&root, &anchor)?;
            }
            for path in super::skills::document::discover_documents(
                &root,
                &mut budget,
                true,
            )? {
                let (header, canonical) =
                    super::skills::document::frontmatter(&path, &root)?;
                if !seen.insert(canonical.clone()) {
                    continue;
                }
                let metadata = parse(&header, &canonical)?.0;
                if let Some(winner) =
                    prompts.iter().find(|p| p.name == metadata.name)
                {
                    conflicts.push(format!(
                        "{}: {} <- {}",
                        metadata.name, winner.location, metadata.location
                    ));
                    continue;
                }
                if prompts.len() >= 256 {
                    return Err(SourceError::new(
                        SourceErrorKind::TooLarge,
                        &root,
                    ));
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
    /// 校验工作区、目录代次和当前元数据后，按参数生成普通用户正文。
    /// 文件变化、撤权、未知名称或参数错误均拒绝；模板中的 shell 文本保持字面量。
    pub fn expand_for(
        &self,
        workspace: &Path,
        name: &str,
        generation: u64,
        args: &str,
    ) -> magumu_run_controller::Result<String> {
        let visible = self.snapshot_for(workspace).map_err(source_error)?;
        if visible.generation != generation {
            return Err(magumu_run_controller::Error::InvalidTransition(
                "提示词目录已重载，候选失效".into(),
            ));
        }
        let metadata = visible
            .prompts
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| {
                magumu_run_controller::Error::Unknown(format!("prompt:{name}"))
            })?;
        let path = Path::new(&metadata.location);
        let roots = self.roots(self.current.borrow().trusted);
        let root = roots
            .iter()
            .filter_map(|(r, _)| r.canonicalize().ok())
            .find(|r| path.starts_with(r))
            .ok_or_else(|| {
                source_error(SourceError::new(
                    SourceErrorKind::OutsideTrustedRoot,
                    path,
                ))
            })?;
        let (text, canonical) =
            super::files::read_text(path, &root).map_err(source_error)?;
        let (actual, body) = parse(&text, &canonical).map_err(source_error)?;
        if &actual != metadata {
            return Err(magumu_run_controller::Error::InvalidTransition(
                "提示词元数据已变化，请重载".into(),
            ));
        }
        expand_arguments(metadata, body, args)
    }
}
fn expand_arguments(
    metadata: &Metadata,
    body: &str,
    args: &str,
) -> magumu_run_controller::Result<String> {
    let tokens = magumu_tui::command_syntax::tokenize(args);
    if tokens.len() > metadata.parameters.len()
        || tokens
            .iter()
            .any(|t| t.quote != magumu_tui::command_syntax::Quote::None)
    {
        return Err(magumu_run_controller::Error::InvalidArguments(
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
                magumu_run_controller::Error::InvalidArguments(format!(
                    "提示词缺少参数：{}",
                    parameter.name
                ))
            })?;
        values.insert(parameter.name.as_str(), value);
    }
    expand_template(body, &values)
}
fn parse<'a>(text: &'a str, path: &Path) -> SourceResult<(Metadata, &'a str)> {
    if super::formats::org(path) {
        let (mut fields, body) = super::formats::org_header(text, path)?;
        let name = fields.remove("name").ok_or_else(|| invalid(path))?;
        let description =
            fields.remove("description").ok_or_else(|| invalid(path))?;
        let parameters = fields
            .remove("parameters")
            .map(|value| {
                serde_yaml::from_str(&value).map_err(|_| invalid(path))
            })
            .transpose()?
            .unwrap_or_default();
        return Ok((
            validate(
                Header {
                    name,
                    description,
                    parameters,
                },
                path,
            )?,
            body,
        ));
    }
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
            let header: Header = serde_yaml::from_str(&text[start..offset])
                .map_err(|_| invalid(path))?;
            return Ok((validate(header, path)?, &text[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err(invalid(path))
}
fn validate(header: Header, path: &Path) -> SourceResult<Metadata> {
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
    Ok(Metadata {
        name: header.name,
        description,
        location,
        parameters: header.parameters,
    })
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
fn source_error(error: SourceError) -> magumu_run_controller::Error {
    super::service::SourceFailure::from(error).into_agent_error()
}
/// Single pass: substituted values are literal data, never reparsed as templates.
pub fn expand_template(
    body: &str,
    values: &BTreeMap<&str, String>,
) -> magumu_run_controller::Result<String> {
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
            let end = tail.find("}}").ok_or_else(|| {
                magumu_run_controller::Error::InvalidArguments(
                    "模板占位符未闭合".into(),
                )
            })?;
            let name = &tail[..end];
            let value = values.get(name).ok_or_else(|| {
                magumu_run_controller::Error::InvalidArguments(format!(
                    "模板参数未声明：{name}"
                ))
            })?;
            output.push_str(value);
            rest = &tail[end + 2..];
        } else {
            let character = rest.chars().next().unwrap();
            output.push(character);
            rest = &rest[character.len_utf8()..];
        }
        if output.len() > 2 * 1024 * 1024 {
            return Err(magumu_run_controller::Error::InvalidArguments(
                "展开提示词超过2MiB".into(),
            ));
        }
    }
    Ok(output)
}
