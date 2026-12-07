//! 受信技能目录：只冻结元数据，正文仅在显式展开时读取。
pub mod commands;
pub(super) mod document;
mod managed;
pub mod service;

use super::{ProjectScope, SourceError, SourceErrorKind, SourceResult};
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
};

/// Skills 所有者独立声明的启动设置。
#[derive(
    Clone,
    Debug,
    Default,
    Deserialize,
    Serialize,
    composition_config::JsonSchema,
)]
#[schemars(crate = "composition_config::schemars")]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 额外技能根，按配置文件目录解析；仅由可信配置来源授予读取边界。
    #[schemars(length(max = 32))]
    #[schemars(inner(length(min = 1, max = 4096)))]
    pub paths: Vec<PathBuf>,
}

/// 已冻结的技能元数据；location 始终来自规范文件路径。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "app.skill_metadata", version = 1)]
pub struct Skill {
    /// 全目录唯一的命令名称。
    pub name: String,
    /// 单行用途说明。
    pub description: String,
    /// 完整规范路径，供按需读取。
    pub location: String,
    /// 仅允许用户显式调用，系统目录省略该项。
    pub disable_model_invocation: bool,
}

/// 不可变目录；冲突按根顺序优先，根内按路径排序。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.skill_snapshot", version = 1)]
pub struct Snapshot {
    /// 重载代次；补全候选只在该代次有效。
    pub generation: u64,
    /// 按名称排序的胜出项。
    pub skills: Vec<Skill>,
    /// 同名被遮蔽项及胜出位置。
    pub conflicts: Vec<String>,
}
impl Snapshot {
    /// 系统稳定前缀仅包含名称、描述、位置，排除正文及代次。
    pub fn system(&self) -> String {
        let entries: Vec<_> = self
            .skills
            .iter()
            .filter(|skill| !skill.disable_model_invocation)
            .map(|skill| {
                format!(
                    "- {} | {} | {}",
                    skill.name, skill.description, skill.location
                )
            })
            .collect();
        if entries.is_empty() {
            return String::new();
        }
        format!(
            "\n技能目录（指导资料；读取正文须沿用角色权限）：\n{}\n",
            entries.join("\n")
        )
    }
}

struct Published {
    snapshot: Rc<Snapshot>,
    global: Rc<Snapshot>,
    trusted: bool,
}
/// LocalSet 上的目录发布权；克隆只共享同一不可变快照。
#[derive(Clone)]
pub struct SkillCatalog {
    global: PathBuf,
    project: ProjectScope,
    extra: Vec<PathBuf>,
    project_settings: bool,
    current: Rc<RefCell<Published>>,
    reader: Option<super::reader::Reader>,
}
impl SkillCatalog {
    /// 发现全局、额外根和可信项目根；错误时整批拒绝。
    pub fn open(
        global: PathBuf,
        project: ProjectScope,
        settings: Settings,
    ) -> SourceResult<Self> {
        Self::open_scoped(global, project, settings, false)
    }
    /// 配置来源为项目层时，其额外根也随项目批准撤回。
    pub fn open_scoped(
        global: PathBuf,
        project: ProjectScope,
        settings: Settings,
        project_settings: bool,
    ) -> SourceResult<Self> {
        let catalog =
            Self::empty(global, project, settings, project_settings, None)?;
        catalog.reload()?;
        Ok(catalog)
    }
    /// 构建空目录，由调用方选择同步或受管发现后发布首个完整快照。
    fn empty(
        global: PathBuf,
        project: ProjectScope,
        settings: Settings,
        project_settings: bool,
        reader: Option<super::reader::Reader>,
    ) -> SourceResult<Self> {
        if settings.paths.len() > 32
            || settings
                .paths
                .iter()
                .any(|path| path.as_os_str().is_empty() || !path.is_absolute())
        {
            return Err(SourceError::new(
                SourceErrorKind::InvalidConfig,
                &global,
            ));
        }
        Ok(Self {
            global,
            project: project.clone(),
            extra: settings.paths,
            project_settings,
            reader,
            current: Rc::new(RefCell::new(Published {
                snapshot: Rc::new(Snapshot {
                    generation: 0,
                    skills: vec![],
                    conflicts: vec![],
                }),
                global: Rc::new(Snapshot {
                    generation: 0,
                    skills: vec![],
                    conflicts: vec![],
                }),
                trusted: project.trusted,
            })),
        })
    }
    /// 查询只克隆 Rc，读取磁盘仅发生于 reload/use。
    pub fn snapshot(&self) -> Rc<Snapshot> {
        self.current.borrow().snapshot.clone()
    }
    /// 项目作用域须与宿主批准的工作树相同；其他工作树只取全局项。
    pub fn snapshot_for(&self, workspace: &Path) -> SourceResult<Snapshot> {
        let project = ProjectScope::discover(workspace, workspace, false)?;
        if project.root == self.project.root {
            return Ok((*self.snapshot()).clone());
        }
        Ok((*self.current.borrow().global).clone())
    }
    /// 整批成功后发布新代次；失败保留旧目录。
    pub fn reload(&self) -> SourceResult<Rc<Snapshot>> {
        if self.reader.is_some() {
            return Err(SourceError::new(
                SourceErrorKind::ReaderUnavailable,
                &self.global,
            ));
        }
        let generation =
            self.snapshot().generation.checked_add(1).ok_or_else(|| {
                SourceError::new(SourceErrorKind::InvalidScope, &self.global)
            })?;
        let next =
            Rc::new(self.discover(generation, self.current.borrow().trusted)?);
        let global = Rc::new(self.discover(generation, false)?);
        let trusted = self.current.borrow().trusted;
        *self.current.borrow_mut() = Published {
            snapshot: next.clone(),
            global,
            trusted,
        };
        Ok(next)
    }
    /// 撤销立即剔除项目项；读取失败时也先关闭旧目录可见性。
    pub fn revoke_project(&self) -> SourceResult<()> {
        let generation = self.snapshot().generation.saturating_add(1);
        let mut global = (*self.current.borrow().global).clone();
        global.generation = generation;
        let global = Rc::new(global);
        *self.current.borrow_mut() = Published {
            trusted: false,
            snapshot: global.clone(),
            global,
        };
        Ok(())
    }
    /// 显式使用时复核代次、信任、规范路径和 frontmatter。
    pub fn expand(
        &self,
        name: &str,
        generation: u64,
        args: &str,
    ) -> SourceResult<String> {
        let snapshot = self.snapshot();
        if snapshot.generation != generation {
            return Err(SourceError::new(
                SourceErrorKind::StaleSkill,
                Path::new(name),
            ));
        }
        let skill = snapshot
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .ok_or_else(|| {
                SourceError::new(SourceErrorKind::Missing, Path::new(name))
            })?;
        let path = Path::new(&skill.location);
        let root = self
            .roots(self.current.borrow().trusted)
            .into_iter()
            .filter_map(|root| root.canonicalize().ok())
            .find(|root| path.starts_with(root))
            .ok_or_else(|| {
                SourceError::new(SourceErrorKind::OutsideTrustedRoot, path)
            })?;
        let (text, canonical) = super::files::read_text(path, &root)?;
        let (actual, body) = document::parse(&text, &canonical)?;
        if &actual != skill {
            return Err(SourceError::new(SourceErrorKind::SkillChanged, path));
        }
        let base = canonical.parent().unwrap_or(&canonical).display();
        Ok(format!(
            "技能：{}\n来源：{}\n相对路径基准：{}\n参数原文：\n{}\n\n{}",
            skill.name, skill.location, base, args, body
        ))
    }
    fn roots(&self, trusted: bool) -> Vec<PathBuf> {
        let mut roots = vec![self.global.join("skills")];
        if trusted || !self.project_settings {
            roots.extend(self.extra.clone());
        }
        if trusted {
            roots.push(self.project.root.join(".magumu/skills"));
        }
        roots
    }
    fn discover(
        &self,
        generation: u64,
        trusted: bool,
    ) -> SourceResult<Snapshot> {
        let mut skills: Vec<Skill> = vec![];
        let mut seen = BTreeSet::new();
        let mut conflicts = vec![];
        let mut budget = 4096usize;
        let mut seen_roots = BTreeSet::new();
        for root in self.roots(trusted) {
            let anchor = if root == self.global.join("skills") {
                &self.global
            } else if root == self.project.root.join(".magumu/skills") {
                &self.project.root
            } else {
                &root
            };
            if root.symlink_metadata().is_ok() {
                let canonical = super::files::trusted_path(&root, anchor)?;
                if !seen_roots.insert(canonical) {
                    continue;
                }
            }
            for path in document::discover(&root, &mut budget)? {
                let (skill, canonical) = document::metadata(&path, &root)?;
                if !seen.insert(canonical.clone()) {
                    continue;
                }
                if let Some(winner) =
                    skills.iter().find(|s| s.name == skill.name)
                {
                    conflicts.push(format!(
                        "{}: {} <- {}",
                        skill.name, winner.location, skill.location
                    ));
                } else {
                    if skills.len() >= 256 {
                        return Err(SourceError::new(
                            SourceErrorKind::TooLarge,
                            &root,
                        ));
                    }
                    skills.push(skill);
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Snapshot {
            generation,
            skills,
            conflicts,
        })
    }
}
