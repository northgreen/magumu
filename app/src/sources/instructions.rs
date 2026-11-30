//! 指令来源发现、预算检查与单线程快照发布
//!
//! Loader 读取可信祖先链，Store 持有已发布 Rc；请求不从磁盘拼接新正文
//! reload 整批读取、验证后一次发布；失败时旧 Rc、generation 和 digest 不变
use super::{SourceError, SourceErrorKind, SourceResult, configuration::digest, files::read_text};
use magumu_agent::instructions::{InstructionSection, InstructionSnapshot, InstructionSource};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
};

const TOTAL_LIMIT: usize = 8 * 1024 * 1024;
mod managed;
#[derive(Clone, Debug)]
/// 一次宿主选择的工作树与活动目录，不从模型输入推断活动目录
pub struct ProjectScope {
    /// 最近的 Git/JJ 边界，找不到时采用 workspace
    pub root: PathBuf,
    /// 已规范化的 agent 工作区
    pub workspace: PathBuf,
    /// 已规范化且位于 workspace 下的活动目录
    pub active: PathBuf,
    /// 只能由可信宿主设置；项目文件无此字段。
    pub trusted: bool,
}
impl ProjectScope {
    /// 规范化目录并发现项目根；越界、嵌套仓库或不存在目录返回 InvalidScope
    pub fn discover(workspace: &Path, active: &Path, trusted: bool) -> SourceResult<Self> {
        let workspace = canonical_directory(workspace)?;
        let active = canonical_directory(active)?;
        if !active.starts_with(&workspace) {
            return Err(SourceError::new(SourceErrorKind::InvalidScope, &active));
        }
        let root = workspace
            .ancestors()
            .find(|p| boundary(p))
            .unwrap_or(&workspace)
            .to_owned();
        for path in active.ancestors().take_while(|p| *p != workspace) {
            if boundary(path) {
                return Err(SourceError::new(SourceErrorKind::InvalidScope, path));
            }
        }
        Ok(Self {
            root,
            workspace,
            active,
            trusted,
        })
    }
}
fn boundary(path: &Path) -> bool {
    path.join(".git").exists() || path.join(".jj").exists()
}
fn canonical_directory(path: &Path) -> SourceResult<PathBuf> {
    path.canonicalize()
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| SourceError::new(SourceErrorKind::InvalidScope, path))
}
#[derive(Clone, Debug)]
/// 从全局目录和一个明确项目作用域构建指令快照的读取器
pub struct InstructionLoader {
    /// 全局 AGENTS.md 及 APPEND_SYSTEM.md 所在目录
    pub global: PathBuf,
    /// 项目祖先链及宿主授予的读取信任
    pub project: ProjectScope,
}
impl InstructionLoader {
    /// 读取来源并以调用方给定代次冻结；文件或累计预算失败不返回部分正文
    pub fn load(&self, generation: u64) -> SourceResult<InstructionSnapshot> {
        self.load_using(generation, None)
    }
    fn load_using(
        &self,
        generation: u64,
        frozen: Option<&InstructionSnapshot>,
    ) -> SourceResult<InstructionSnapshot> {
        self.load_formats(generation, frozen, super::formats::BUILTIN)
    }
    fn load_formats(
        &self,
        generation: u64,
        frozen: Option<&InstructionSnapshot>,
        extensions: &[&str],
    ) -> SourceResult<InstructionSnapshot> {
        let mut draft = Draft::default();
        let global = super::formats::select_with(&self.global, "AGENTS", extensions)?;
        if !draft.copy_frozen(frozen, &global)? {
            draft.optional(&global, &self.global, "global", true)?;
        }
        self.load_project_rules(&mut draft, extensions)?;
        self.load_append(&mut draft, frozen, extensions)?;
        Ok(draft.freeze(generation))
    }
    fn load_project_rules(&self, draft: &mut Draft, extensions: &[&str]) -> SourceResult<()> {
        let mut chain = self
            .project
            .active
            .ancestors()
            .take_while(|p| p.starts_with(&self.project.root))
            .map(Path::to_owned)
            .collect::<Vec<_>>();
        chain.reverse();
        for directory in chain {
            draft.optional(
                &if self.project.trusted {
                    super::formats::select_with(&directory, "AGENTS", extensions)?
                } else {
                    directory.join("AGENTS.md")
                },
                &self.project.root,
                "project",
                self.project.trusted,
            )?;
        }
        Ok(())
    }
    fn load_append(
        &self,
        draft: &mut Draft,
        frozen: Option<&InstructionSnapshot>,
        extensions: &[&str],
    ) -> SourceResult<()> {
        let append = if self.project.trusted {
            super::formats::select_with(
                &self.project.root.join(".magumu"),
                "APPEND_SYSTEM",
                extensions,
            )?
        } else {
            self.project.root.join(".magumu/APPEND_SYSTEM.md")
        };
        let loaded = draft.optional(&append, &self.project.root, "append", self.project.trusted)?;
        if !loaded {
            let append = super::formats::select_with(&self.global, "APPEND_SYSTEM", extensions)?;
            if !draft.copy_frozen(frozen, &append)? {
                draft.optional(&append, &self.global, "append", true)?;
            }
        }
        Ok(())
    }
}
#[derive(Default)]
struct Draft {
    sources: Vec<InstructionSource>,
    sections: Vec<InstructionSection>,
    total: usize,
    seen: BTreeSet<PathBuf>,
}
impl Draft {
    fn freeze(self, generation: u64) -> InstructionSnapshot {
        let mut identity = Vec::new();
        for source in &self.sources {
            // 长度分隔防止来源路径或 scope 拼接歧义；不把权限缓存进 digest。
            for field in [&source.path, &source.scope, &source.status, &source.digest] {
                identity.extend_from_slice(&(field.len() as u64).to_le_bytes());
                identity.extend_from_slice(field.as_bytes());
            }
            if let Some(canonical) = &source.canonical_path {
                identity.extend_from_slice(&(canonical.len() as u64).to_le_bytes());
                identity.extend_from_slice(canonical.as_bytes());
            }
        }
        InstructionSnapshot {
            generation,
            digest: digest(&identity),
            sections: self.sections,
            sources: self.sources,
        }
    }
    fn copy_frozen(
        &mut self,
        frozen: Option<&InstructionSnapshot>,
        path: &Path,
    ) -> SourceResult<bool> {
        let Some(frozen) = frozen else {
            return Ok(false);
        };
        let logical = path.display().to_string();
        let Some(source) = frozen.sources.iter().find(|s| s.path == logical) else {
            return Ok(false);
        };
        self.sources.push(source.clone());
        // 读取边界明确拒绝不可表示的路径；内部去重不以 lossy 字符串替代身份。
        if let Some(canonical) = &source.canonical_path {
            self.seen.insert(PathBuf::from(canonical));
        }
        if let Some(section) = frozen.sections.iter().find(|s| s.source.path == logical) {
            self.reserve(section.text.len(), path)?;
            self.sections.push(section.clone());
        }
        Ok(true)
    }
    /// 冻结复制与磁盘读取共用总预算；超限只丢弃草稿，不截断正文。
    fn reserve(&mut self, bytes: usize, path: &Path) -> SourceResult<()> {
        self.total = self
            .total
            .checked_add(bytes)
            .filter(|total| *total <= TOTAL_LIMIT)
            .ok_or_else(|| SourceError::new(SourceErrorKind::TooLarge, path))?;
        Ok(())
    }
    fn optional(
        &mut self,
        path: &Path,
        root: &Path,
        scope: &str,
        trusted: bool,
    ) -> SourceResult<bool> {
        let mut source = InstructionSource {
            path: path.display().to_string(),
            canonical_path: None,
            scope: scope.into(),
            status: "untrusted".into(),
            digest: String::new(),
            bytes: 0,
        };
        if !trusted {
            self.sources.push(source);
            return Ok(false);
        }
        let (text, canonical) = match read_text(path, root) {
            Ok(result) => result,
            Err(error) if error.kind == SourceErrorKind::Missing => {
                source.status = "missing".into();
                self.sources.push(source);
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        source.canonical_path = Some(canonical.display().to_string());
        source.bytes = text.len() as u64;
        source.digest = digest(text.as_bytes());
        if !self.seen.insert(canonical) {
            source.status = "shadowed".into();
            self.sources.push(source);
            return Ok(true);
        }
        self.reserve(text.len(), path)?;
        source.status = "loaded".into();
        self.sources.push(source.clone());
        self.sections.push(InstructionSection { source, text });
        Ok(true)
    }
}
#[derive(Clone)]
/// 共享发布权的指令存储；克隆句柄共享主快照和已发现作用域
///
/// Rc/RefCell 限于 LocalSet，所有借用在同步方法内结束，不跨 await
pub struct InstructionStore {
    loader: InstructionLoader,
    current: Rc<RefCell<Published>>,
    reader: Option<super::reader::Reader>,
}
struct Published {
    primary: Rc<InstructionSnapshot>,
    scoped: Vec<ScopedSnapshot>,
}
struct ScopedSnapshot {
    loader: InstructionLoader,
    snapshot: Rc<InstructionSnapshot>,
}
impl InstructionStore {
    /// 首次加载 generation=1；任何来源错误均不创建可用存储
    pub fn open(loader: InstructionLoader) -> SourceResult<Self> {
        let primary = Rc::new(loader.load(1)?);
        let current = Rc::new(RefCell::new(Published {
            primary,
            scoped: Vec::new(),
        }));
        Ok(Self {
            loader,
            current,
            reader: None,
        })
    }
    /// 返回当前主快照的 Rc，不读盘；请求持有该 Rc 直到提交结束
    pub fn snapshot(&self) -> Rc<InstructionSnapshot> {
        self.current.borrow().primary.clone()
    }
    /// 由宿主在 agent 创建/切换工作区时显式准备独立来源。
    /// 同仓库其他 worktree/jj workspace 不继承当前工作树的项目批准。
    /// 返回独立存储；目录、信任边界或来源预算失败通过 SourceError 返回
    pub fn for_workspace(&self, workspace: &Path, active: &Path) -> SourceResult<Self> {
        if self.reader.is_some() {
            return Err(SourceError::new(SourceErrorKind::ReaderUnavailable, active));
        }
        let mut project = ProjectScope::discover(workspace, active, false)?;
        project.trusted = self.loader.project.trusted && project.root == self.loader.project.root;
        Self::open(InstructionLoader {
            global: self.loader.global.clone(),
            project,
        })
    }
    /// 新 agent/workspace 第一次使用时只发现该祖先链；后续请求使用已发布值。
    /// active 必须由宿主明确选择，读取工具不会调用此方法改变活动目录。
    /// 未命中时同步读取并缓存，失败不缓存；最多保留 128 个附加作用域
    pub fn snapshot_for(
        &self,
        workspace: &Path,
        active: &Path,
    ) -> SourceResult<Rc<InstructionSnapshot>> {
        if self.reader.is_some() {
            return Err(SourceError::new(SourceErrorKind::ReaderUnavailable, active));
        }
        let mut project = ProjectScope::discover(workspace, active, false)?;
        project.trusted = self.loader.project.trusted && project.root == self.loader.project.root;
        let current = self.current.borrow();
        if project.workspace == self.loader.project.workspace
            && project.active == self.loader.project.active
        {
            return Ok(current.primary.clone());
        }
        if let Some(found) = current.scoped.iter().find(|s| {
            s.loader.project.workspace == project.workspace
                && s.loader.project.active == project.active
        }) {
            return Ok(found.snapshot.clone());
        }
        if current.scoped.len() >= 128 {
            return Err(SourceError::new(SourceErrorKind::TooLarge, active));
        }
        let loader = InstructionLoader {
            global: self.loader.global.clone(),
            project,
        };
        let snapshot =
            Rc::new(loader.load_using(current.primary.generation, Some(&current.primary))?);
        drop(current);
        self.current.borrow_mut().scoped.push(ScopedSnapshot {
            loader,
            snapshot: snapshot.clone(),
        });
        Ok(snapshot)
    }
    /// 重新读取主来源及全部已发现作用域，然后一次替换已发布集合
    ///
    /// 代次溢出、任一读取或预算错误均保留整批旧快照；在途 Rc 不变
    pub fn reload(&self) -> SourceResult<Rc<InstructionSnapshot>> {
        if self.reader.is_some() {
            return Err(SourceError::new(
                SourceErrorKind::ReaderUnavailable,
                &self.loader.global,
            ));
        }
        let generation =
            self.snapshot().generation.checked_add(1).ok_or_else(|| {
                SourceError::new(SourceErrorKind::InvalidScope, &self.loader.global)
            })?;
        let next = Rc::new(self.loader.load(generation)?);
        let scoped = self
            .current
            .borrow()
            .scoped
            .iter()
            .map(|scope| {
                Ok(ScopedSnapshot {
                    loader: scope.loader.clone(),
                    snapshot: Rc::new(scope.loader.load_using(generation, Some(&next))?),
                })
            })
            .collect::<SourceResult<Vec<_>>>()?;
        // 所有 fallible 工作结束后才取得可变借用，防止部分作用域先发布
        *self.current.borrow_mut() = Published {
            primary: next.clone(),
            scoped,
        };
        Ok(next)
    }
}
