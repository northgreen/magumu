use super::*;

type FrozenSection = (InstructionSection, InstructionSource);

pub(in crate::sources) struct FrozenModelPrompts {
    explicit: BTreeMap<String, FrozenSection>,
    project: FrozenDirectory,
    global: FrozenDirectory,
}

struct FrozenDirectory {
    path: PathBuf,
    trusted: bool,
    entries: BTreeMap<String, SourceResult<FrozenSection>>,
}

impl FrozenDirectory {
    fn load(path: PathBuf, root: &Path, trusted: bool) -> SourceResult<Self> {
        let mut frozen = Self {
            path,
            trusted,
            entries: BTreeMap::new(),
        };
        if !trusted {
            return Ok(frozen);
        }
        let directory = match std::fs::read_dir(&frozen.path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(frozen);
            }
            Err(_) => {
                return Err(SourceError::new(
                    SourceErrorKind::Io,
                    &frozen.path,
                ));
            }
        };
        for entry in directory {
            let entry = entry.map_err(|_| {
                SourceError::new(SourceErrorKind::Io, &frozen.path)
            })?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned)
            else {
                continue;
            };
            if !name.ends_with(".md") {
                continue;
            }
            frozen
                .entries
                .insert(name, read_section(&entry.path(), root));
        }
        Ok(frozen)
    }

    fn select(
        &self,
        filename: &str,
    ) -> SourceResult<(Option<InstructionSection>, InstructionSource)> {
        let path = self.path.join(filename);
        let Some(entry) = self.entries.get(filename) else {
            return Ok((
                None,
                candidate(
                    &path,
                    if self.trusted { "missing" } else { "untrusted" },
                ),
            ));
        };
        match entry {
            Ok((section, source)) => {
                Ok((Some(section.clone()), source.clone()))
            }
            Err(error) if error.kind == SourceErrorKind::Missing => {
                Ok((None, candidate(&path, "missing")))
            }
            Err(error) => Err(error.clone()),
        }
    }
}

impl ModelPrompts {
    pub(in crate::sources) fn freeze(
        &self,
        workspace: &Path,
    ) -> SourceResult<FrozenModelPrompts> {
        let scope = ProjectScope::discover(workspace, workspace, false)?;
        let trusted = self.project.trusted && scope.root == self.project.root;
        let explicit = self
            .explicit
            .iter()
            .map(|(alias, (path, root))| {
                read_section(path, root).map(|section| (alias.clone(), section))
            })
            .collect::<SourceResult<_>>()?;
        let frozen = FrozenModelPrompts {
            explicit,
            project: FrozenDirectory::load(
                scope.root.join(".magumu/model-prompts"),
                &scope.root,
                trusted,
            )?,
            global: FrozenDirectory::load(
                self.global.join("model-prompts"),
                &self.global,
                true,
            )?,
        };
        for target in &self.targets {
            frozen.select(target)?;
        }
        Ok(frozen)
    }
}

impl FrozenModelPrompts {
    pub(in crate::sources) fn select(
        &self,
        target: &ModelTarget,
    ) -> SourceResult<Selection> {
        if let Some((section, source)) = self.explicit.get(&target.alias) {
            return Ok(Selection {
                section: Some(section.clone()),
                sources: vec![source.clone()],
            });
        }
        let filename = magumu_run_controller::runtime_prompt::model_filename(
            &target.model,
        );
        let mut sources = Vec::new();
        let mut selected = None;
        for directory in [&self.project, &self.global] {
            let (section, mut source) = directory.select(&filename)?;
            if section.is_some() {
                if selected.is_some() {
                    source.status = "shadowed".into();
                } else {
                    selected = section;
                }
            }
            sources.push(source);
        }
        if let Some(section) =
            magumu_run_controller::runtime_prompt::model_section(&target.model)
        {
            let mut source = candidate(Path::new(&section.source), "builtin");
            source.digest = section.digest.clone();
            source.bytes = section.text.len() as u64;
            if selected.is_some() {
                source.status = "shadowed".into();
            } else {
                selected = Some(section);
            }
            sources.push(source);
        }
        Ok(Selection {
            section: selected,
            sources,
        })
    }
}
