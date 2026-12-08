//! 受管Reader的异步读取；全部候选成功后才取得发布权。
use super::*;
use crate::sources::reader::Reader;
use magumu_document_reader::Kind;

impl InstructionLoader {
    async fn load_managed(
        &self,
        generation: u64,
        frozen: Option<&InstructionSnapshot>,
        reader: &Reader,
    ) -> SourceResult<InstructionSnapshot> {
        let mut snapshot =
            self.load_formats(generation, frozen, &reader.extensions())?;
        for section in &snapshot.sections {
            let path = Path::new(&section.source.path);
            if !super::super::formats::supported(path) {
                reader
                    .read(path, section.text.clone(), Kind::Instruction, false)
                    .await?;
            }
        }
        // 原始source.digest保持字节摘要，集合指纹另外绑定Reader版本。
        let identity =
            format!("{}\0{}", snapshot.digest, reader.implementation());
        snapshot.digest = digest(identity.as_bytes());
        Ok(snapshot)
    }
}
impl InstructionStore {
    pub(in crate::sources) async fn freeze_agent_batch(
        &self,
        workspace: &Path,
        active: &Path,
    ) -> SourceResult<Rc<AgentPromptBatch>> {
        let instructions =
            self.freeze_for_agent_async(workspace, active).await?;
        let models = self
            .model_prompts
            .as_ref()
            .map(|catalog| catalog.freeze(workspace))
            .transpose()?;
        Ok(Rc::new(AgentPromptBatch {
            instructions,
            roles: self.current.borrow().roles.clone(),
            models,
        }))
    }
    /// Agent 创建时沿已批准作用域读取完整正文，冻结值由该 Agent 持有。
    /// 每次创建都读取当时来源；请求期复用冻结值，Reader 换代亦保持正文。
    pub async fn freeze_for_agent_async(
        &self,
        workspace: &Path,
        active: &Path,
    ) -> SourceResult<Rc<InstructionSnapshot>> {
        let Some(reader) = &self.reader else {
            return self.freeze_for_agent(workspace, active);
        };
        let loader = self.loader_for_agent(workspace, active)?;
        let generation = self.snapshot().generation;
        Ok(Rc::new(
            loader.load_managed(generation, None, reader).await?,
        ))
    }

    /// 原Application先装配Reader，再初始化来源；纯内置测试沿用open。
    pub async fn open_async(
        loader: InstructionLoader,
        reader: Option<Reader>,
    ) -> SourceResult<Self> {
        let Some(reader) = reader else {
            return Self::open(loader);
        };
        let primary = Rc::new(loader.load_managed(1, None, &reader).await?);
        Ok(Self {
            loader,
            reader: Some(reader),
            model_prompts: None,
            current: Rc::new(RefCell::new(Published {
                primary,
                scoped: vec![],
                roles: Rc::default(),
                models: ModelPublication::default(),
            })),
        })
    }
    /// 新作用域读取沿同一Reader和来源批准；失败保持原缓存。
    pub async fn snapshot_for_async(
        &self,
        workspace: &Path,
        active: &Path,
    ) -> SourceResult<Rc<InstructionSnapshot>> {
        let Some(reader) = &self.reader else {
            return self.snapshot_for(workspace, active);
        };
        let mut project = ProjectScope::discover(workspace, active, false)?;
        project.trusted = self.loader.project.trusted
            && project.root == self.loader.project.root;
        let (generation, primary) = {
            let current = self.current.borrow();
            if project.workspace == self.loader.project.workspace
                && project.active == self.loader.project.active
            {
                return Ok(current.primary.clone());
            }
            if let Some(found) = current.scoped.iter().find(|scope| {
                scope.loader.project.workspace == project.workspace
                    && scope.loader.project.active == project.active
            }) {
                return Ok(found.snapshot.clone());
            }
            if current.scoped.len() >= 128 {
                return Err(SourceError::new(
                    SourceErrorKind::TooLarge,
                    active,
                ));
            }
            (current.primary.generation, current.primary.clone())
        };
        let loader = InstructionLoader {
            global: self.loader.global.clone(),
            project,
        };
        let snapshot = Rc::new(
            loader
                .load_managed(generation, Some(&primary), reader)
                .await?,
        );
        let mut current = self.current.borrow_mut();
        if current.primary.generation != generation {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                active,
            ));
        }
        if let Some(found) = current.scoped.iter().find(|scope| {
            scope.loader.project.workspace == loader.project.workspace
                && scope.loader.project.active == loader.project.active
        }) {
            return Ok(found.snapshot.clone());
        }
        current.scoped.push(ScopedSnapshot {
            loader,
            snapshot: snapshot.clone(),
        });
        Ok(snapshot)
    }
    /// 异步重载完整批次，桥接失败和并发代次变化均保留旧快照。
    pub async fn reload_async(&self) -> SourceResult<Rc<InstructionSnapshot>> {
        self.reload_with_role_snapshot(None).await
    }

    pub(in crate::sources) async fn reload_with_role_snapshot(
        &self,
        roles: Option<BTreeMap<String, magumu_run_controller::Role>>,
    ) -> SourceResult<Rc<InstructionSnapshot>> {
        let roles = self.freeze_roles(roles)?;
        if let Some(catalog) = &self.model_prompts {
            catalog.freeze(&self.loader.project.workspace)?;
        }
        let Some(reader) = &self.reader else {
            return self.reload_with_roles(roles);
        };
        let (previous, loaders, targets) = {
            let current = self.current.borrow();
            (
                current.primary.generation,
                current
                    .scoped
                    .iter()
                    .map(|s| s.loader.clone())
                    .collect::<Vec<_>>(),
                current.models.targets(),
            )
        };
        let generation = previous.checked_add(1).ok_or_else(|| {
            SourceError::new(SourceErrorKind::InvalidScope, &self.loader.global)
        })?;
        let next =
            Rc::new(self.loader.load_managed(generation, None, reader).await?);
        let mut scoped = vec![];
        for loader in loaders {
            let snapshot = Rc::new(
                loader.load_managed(generation, Some(&next), reader).await?,
            );
            scoped.push(ScopedSnapshot { loader, snapshot });
        }
        let target_count = targets.len();
        let models =
            ModelPublication::load(self.model_prompts.as_ref(), targets)?;
        let mut current = self.current.borrow_mut();
        if current.primary.generation != previous
            || current.scoped.len() != scoped.len()
            || current.models.len() != target_count
        {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                &self.loader.global,
            ));
        }
        *current = Published {
            primary: next.clone(),
            scoped,
            roles: roles.unwrap_or_else(|| current.roles.clone()),
            models,
        };
        Ok(next)
    }

    /// 从同一发布批次冻结来源指令及匹配的角色和模型层。
    pub(in crate::sources) async fn prompt_snapshot_for_async(
        &self,
        workspace: &Path,
        active: &Path,
        role: Option<&str>,
        target: Option<&crate::sources::model_prompts::ModelTarget>,
    ) -> SourceResult<PromptBatch> {
        let instructions = self.snapshot_for_async(workspace, active).await?;
        let published = self.current.borrow();
        if instructions.generation != published.primary.generation {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                active,
            ));
        }
        drop(published);
        self.prompt_snapshot_for_frozen(instructions, workspace, role, target)
    }

    /// 已冻结正文直接参与角色与模型装配，保持原 Agent 的来源代次。
    pub(in crate::sources) fn prompt_snapshot_for_frozen(
        &self,
        instructions: Rc<InstructionSnapshot>,
        workspace: &Path,
        role: Option<&str>,
        target: Option<&crate::sources::model_prompts::ModelTarget>,
    ) -> SourceResult<PromptBatch> {
        let mut published = self.current.borrow_mut();
        let role = role.and_then(|name| published.roles.get(name)).cloned();
        let model = match (self.model_prompts.as_ref(), target) {
            (Some(catalog), Some(target)) => {
                Some(published.models.select(catalog, workspace, target)?)
            }
            _ => None,
        };
        Ok(PromptBatch {
            instructions,
            role,
            model,
        })
    }
}
