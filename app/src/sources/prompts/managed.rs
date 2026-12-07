//! 可选格式预设与技能共用受管Reader，保留原参数展开合同。
use super::*;
use crate::sources::reader::Reader;
use magumu_document_reader::Kind;
impl Catalog {
    /// 在唯一Application的Reader完成装配后发现预设。
    pub async fn open_async(
        global: PathBuf,
        project: ProjectScope,
        reader: Option<Reader>,
    ) -> SourceResult<Self> {
        let catalog = Self {
            global,
            reader,
            current: Rc::new(RefCell::new(Published {
                snapshot: Snapshot::default(),
                global: Snapshot::default(),
                trusted: project.trusted,
            })),
            project,
        };
        catalog.reload_async().await?;
        Ok(catalog)
    }
    /// 两份候选全成功后发布，跨await代次变化拒绝覆盖。
    pub async fn reload_async(&self) -> SourceResult<Snapshot> {
        let Some(reader) = &self.reader else {
            return self.reload();
        };
        let (previous, trusted) = {
            let current = self.current.borrow();
            (current.snapshot.generation, current.trusted)
        };
        let generation = previous
            .checked_add(1)
            .ok_or_else(|| invalid(&self.global))?;
        let snapshot =
            self.discover_managed(generation, trusted, reader).await?;
        let global = self.discover_managed(generation, false, reader).await?;
        let mut current = self.current.borrow_mut();
        if current.snapshot.generation != previous || current.trusted != trusted
        {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                &self.global,
            ));
        }
        *current = Published {
            trusted,
            snapshot: snapshot.clone(),
            global,
        };
        Ok(snapshot)
    }
    async fn discover_managed(
        &self,
        generation: u64,
        trusted: bool,
        reader: &Reader,
    ) -> SourceResult<Snapshot> {
        let mut prompts: Vec<Metadata> = vec![];
        let mut conflicts = vec![];
        let mut seen = BTreeSet::new();
        let mut budget = 4096;
        for (root, anchor) in self.roots(trusted) {
            if root.symlink_metadata().is_ok() {
                super::super::files::trusted_path(&root, &anchor)?;
            }
            let paths =
                super::super::skills::document::discover_documents_with(
                    &root,
                    &mut budget,
                    true,
                    &reader.extensions(),
                )?;
            for path in paths {
                let (metadata, canonical) =
                    if super::super::formats::supported(&path) {
                        let (header, canonical) =
                            super::super::skills::document::frontmatter(
                                &path, &root,
                            )?;
                        (parse(&header, &canonical)?.0, canonical)
                    } else {
                        let (header, canonical) =
                            super::super::files::read_prefix(&path, &root)?;
                        let output = reader
                            .read(&canonical, header, Kind::Preset, true)
                            .await?;
                        (
                            from_reader(
                                output
                                    .metadata
                                    .ok_or_else(|| invalid(&path))?,
                                &canonical,
                            )?,
                            canonical,
                        )
                    };
                if !seen.insert(canonical) {
                    continue;
                }
                if let Some(winner) =
                    prompts.iter().find(|p| p.name == metadata.name)
                {
                    conflicts.push(format!(
                        "{}: {} <- {}",
                        metadata.name, winner.location, metadata.location
                    ));
                } else {
                    if prompts.len() >= 256 {
                        return Err(SourceError::new(
                            SourceErrorKind::TooLarge,
                            &root,
                        ));
                    }
                    prompts.push(metadata);
                }
            }
        }
        prompts.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Snapshot {
            generation,
            prompts,
            conflicts,
        })
    }
    /// 用户调用时复核来源与元数据，正文保持原格式后进行参数替换。
    pub async fn expand_for_async(
        &self,
        workspace: &Path,
        name: &str,
        generation: u64,
        args: &str,
    ) -> magumu_run_controller::Result<String> {
        let Some(reader) = &self.reader else {
            return self.expand_for(workspace, name, generation, args);
        };
        let visible = self.snapshot_for(workspace).map_err(source_error)?;
        if visible.generation != generation {
            return Err(source_error(SourceError::new(
                SourceErrorKind::StaleSkill,
                Path::new(name),
            )));
        }
        let metadata = visible
            .prompts
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| {
                magumu_run_controller::Error::Unknown(format!("prompt:{name}"))
            })?;
        let path = Path::new(&metadata.location);
        if super::super::formats::supported(path) {
            return self.expand_for(workspace, name, generation, args);
        }
        let root = self
            .roots(self.current.borrow().trusted)
            .into_iter()
            .filter_map(|(root, _)| root.canonicalize().ok())
            .find(|root| path.starts_with(root))
            .ok_or_else(|| {
                source_error(SourceError::new(
                    SourceErrorKind::OutsideTrustedRoot,
                    path,
                ))
            })?;
        let (text, canonical) = super::super::files::read_text(path, &root)
            .map_err(source_error)?;
        let output = reader
            .read(path, text, Kind::Preset, false)
            .await
            .map_err(source_error)?;
        let actual = from_reader(
            output.metadata.ok_or_else(|| source_error(invalid(path)))?,
            &canonical,
        )
        .map_err(source_error)?;
        if &actual != metadata || self.snapshot().generation != generation {
            return Err(source_error(SourceError::new(
                SourceErrorKind::SkillChanged,
                path,
            )));
        }
        expand_arguments(metadata, &output.body, args)
    }
}
fn from_reader(
    metadata: magumu_document_reader::Metadata,
    path: &Path,
) -> SourceResult<Metadata> {
    if metadata.path.as_ref().is_some_and(|p| Path::new(p) != path) {
        return Err(invalid(path));
    }
    validate(
        Header {
            name: metadata.name,
            description: metadata.description,
            parameters: metadata
                .parameters
                .into_iter()
                .map(|p| Parameter {
                    name: p.name,
                    description: p.description,
                    default: p.default,
                })
                .collect(),
        },
        path,
    )
}
