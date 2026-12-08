//! 受管格式解析与目录原子发布；正文只在显式使用时载入。
use super::*;
use crate::sources::reader::Reader;
use magumu_document_reader::Kind;
impl SkillCatalog {
    /// 原Application中的Reader在来源初始化前就绪。
    pub async fn open_async(
        global: PathBuf,
        project: ProjectScope,
        settings: Settings,
        project_settings: bool,
        reader: Option<Reader>,
    ) -> SourceResult<Self> {
        let catalog =
            Self::empty(global, project, settings, project_settings, reader)?;
        catalog.reload_async().await?;
        Ok(catalog)
    }
    /// 全部元数据读取完成才推进代次；撤权或其他重载打断当前候选。
    pub async fn reload_async(&self) -> SourceResult<Rc<Snapshot>> {
        let Some(reader) = &self.reader else {
            return self.reload();
        };
        let (previous, trusted) = {
            let current = self.current.borrow();
            (current.snapshot.generation, current.trusted)
        };
        let generation = previous.checked_add(1).ok_or_else(|| {
            SourceError::new(SourceErrorKind::InvalidScope, &self.global)
        })?;
        let snapshot =
            Rc::new(self.discover_managed(generation, trusted, reader).await?);
        let global =
            Rc::new(self.discover_managed(generation, false, reader).await?);
        let mut current = self.current.borrow_mut();
        if current.snapshot.generation != previous || current.trusted != trusted
        {
            return Err(SourceError::new(
                SourceErrorKind::ChangedDuringRead,
                &self.global,
            ));
        }
        *current = Published {
            snapshot: snapshot.clone(),
            global,
            trusted,
        };
        Ok(snapshot)
    }
    async fn discover_managed(
        &self,
        generation: u64,
        trusted: bool,
        reader: &Reader,
    ) -> SourceResult<Snapshot> {
        let mut skills: Vec<Skill> = vec![];
        let mut seen = BTreeSet::new();
        let mut roots = BTreeSet::new();
        let mut conflicts = vec![];
        let mut budget = 4096;
        for root in self.roots(trusted) {
            let anchor = if root == self.global.join("skills") {
                &self.global
            } else if root == self.project.root.join(".magumu/skills") {
                &self.project.root
            } else {
                &root
            };
            if root.symlink_metadata().is_ok() {
                let canonical =
                    super::super::files::trusted_path(&root, anchor)?;
                if !roots.insert(canonical) {
                    continue;
                }
            }
            let paths = document::discover_documents_with(
                &root,
                &mut budget,
                false,
                &reader.extensions(),
            )?;
            for path in paths {
                let (skill, canonical) =
                    if super::super::formats::supported(&path) {
                        document::metadata(&path, &root)?
                    } else {
                        let (prefix, canonical) =
                            super::super::files::read_prefix(&path, &root)?;
                        let output = reader
                            .read(&canonical, prefix, Kind::Skill, true)
                            .await?;
                        let metadata = output.metadata.ok_or_else(|| {
                            SourceError::new(
                                SourceErrorKind::InvalidReader,
                                &path,
                            )
                        })?;
                        (
                            document::from_reader(metadata, &canonical)?,
                            canonical,
                        )
                    };
                if !seen.insert(canonical) {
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
    /// 使用时再次检查信任、元数据及代次；Reader退役通过显式错误返回。
    pub async fn expand_async(
        &self,
        name: &str,
        generation: u64,
        args: &str,
    ) -> SourceResult<String> {
        let Some(reader) = &self.reader else {
            return self.expand(name, generation, args);
        };
        let snapshot = self.snapshot();
        if snapshot.generation != generation {
            return Err(SourceError::new(
                SourceErrorKind::StaleSkill,
                Path::new(name),
            ));
        }
        let skill =
            snapshot.skills.iter().find(|s| s.name == name).ok_or_else(
                || SourceError::new(SourceErrorKind::Missing, Path::new(name)),
            )?;
        let path = Path::new(&skill.location);
        if super::super::formats::supported(path) {
            return self.expand(name, generation, args);
        }
        let root = self
            .roots(self.current.borrow().trusted)
            .into_iter()
            .filter_map(|root| root.canonicalize().ok())
            .find(|root| path.starts_with(root))
            .ok_or_else(|| {
                SourceError::new(SourceErrorKind::OutsideTrustedRoot, path)
            })?;
        let (text, canonical) = super::super::files::read_text(path, &root)?;
        let output = reader.read(path, text, Kind::Skill, false).await?;
        let metadata = output.metadata.ok_or_else(|| {
            SourceError::new(SourceErrorKind::InvalidReader, path)
        })?;
        let actual = document::from_reader(metadata, &canonical)?;
        if &actual != skill || self.snapshot().generation != generation {
            return Err(SourceError::new(SourceErrorKind::SkillChanged, path));
        }
        let base = canonical.parent().unwrap_or(&canonical).display();
        Ok(format!(
            "技能：{}\n来源：{}\n相对路径基准：{}\n参数原文：\n{}\n\n{}",
            skill.name, skill.location, base, args, output.body
        ))
    }
}
