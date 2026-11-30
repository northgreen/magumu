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
        let mut snapshot = self.load_formats(generation, frozen, &reader.extensions())?;
        for section in &snapshot.sections {
            let path = Path::new(&section.source.path);
            if !super::super::formats::supported(path) {
                reader
                    .read(path, section.text.clone(), Kind::Instruction, false)
                    .await?;
            }
        }
        // 原始source.digest保持字节摘要，集合指纹另外绑定Reader版本。
        let identity = format!("{}\0{}", snapshot.digest, reader.implementation());
        snapshot.digest = digest(identity.as_bytes());
        Ok(snapshot)
    }
}
impl InstructionStore {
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
            current: Rc::new(RefCell::new(Published {
                primary,
                scoped: vec![],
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
        project.trusted = self.loader.project.trusted && project.root == self.loader.project.root;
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
                return Err(SourceError::new(SourceErrorKind::TooLarge, active));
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
            return Err(SourceError::new(SourceErrorKind::ChangedDuringRead, active));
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
        let Some(reader) = &self.reader else {
            return self.reload();
        };
        let (previous, loaders) = {
            let current = self.current.borrow();
            (
                current.primary.generation,
                current
                    .scoped
                    .iter()
                    .map(|s| s.loader.clone())
                    .collect::<Vec<_>>(),
            )
        };
        let generation = previous
            .checked_add(1)
            .ok_or_else(|| SourceError::new(SourceErrorKind::InvalidScope, &self.loader.global))?;
        let next = Rc::new(self.loader.load_managed(generation, None, reader).await?);
        let mut scoped = vec![];
        for loader in loaders {
            let snapshot = Rc::new(loader.load_managed(generation, Some(&next), reader).await?);
            scoped.push(ScopedSnapshot { loader, snapshot });
        }
        let mut current = self.current.borrow_mut();
        if current.primary.generation != previous || current.scoped.len() != scoped.len() {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                &self.loader.global,
            ));
        }
        *current = Published {
            primary: next.clone(),
            scoped,
        };
        Ok(next)
    }
}
