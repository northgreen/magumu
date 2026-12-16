//! 在来源锁内流式迁移旧 JSONL，再发布同目录的 SQLite 根。
use super::{backend, entities::EntityJournal, import_entities};
use crate::{Result, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const IDENTIFIER: &str = "MAGUMU-ENTITY-JOURNAL-MIGRATION/1";
const HEADER_LIMIT: u64 = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Manifest {
    identifier: String,
    source: Vec<u8>,
    destination: Vec<u8>,
    source_state: Option<SourceState>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SourceState {
    bytes: u64,
    modified: Option<(u64, u32)>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl SourceState {
    fn from(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            bytes: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|time| (time.as_secs(), time.subsec_nanos())),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
        }
    }
}

#[derive(Serialize)]
struct Ready {
    root: backend::Root,
    records: u64,
    source_sha256: Vec<u8>,
}

struct Staging {
    temporary: PathBuf,
    manifest: PathBuf,
    database_owned: bool,
}

impl Staging {
    fn new(destination: &Path) -> Self {
        let temporary = destination.with_extension("migrating.sqlite");
        Self {
            manifest: suffix(&temporary, ".manifest"),
            temporary,
            database_owned: false,
        }
    }

    fn artifacts(&self) -> [PathBuf; 4] {
        [
            suffix(&self.temporary, "-wal"),
            suffix(&self.temporary, "-shm"),
            suffix(&self.temporary, "-journal"),
            self.temporary.clone(),
        ]
    }

    fn discard_previous(&self, expected: &Manifest) -> Result<()> {
        if backend::exists(&self.manifest)? {
            validate_manifest(&self.manifest, expected)?;
            return self.discard(true);
        }
        for path in self.artifacts() {
            if backend::exists(&path)? {
                return Err(backend::io(format!(
                    "unidentified migration temporary: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn discard(&self, database_owned: bool) -> Result<()> {
        let mut paths = Vec::new();
        if database_owned {
            paths.extend(self.artifacts());
        }
        paths.push(self.manifest.clone());
        // 先检查全部类型，再删除；来源路径始终由调用方只读持有。
        for path in &paths {
            if backend::exists(path)? {
                regular_file(path)?;
            }
        }
        for path in paths {
            if backend::exists(&path)? {
                std::fs::remove_file(path)?;
            }
        }
        backend::sync_directory(backend::parent(&self.temporary))
    }
}

/// 调用方须持有来源旁路锁；成功后最终 SQLite 路径成为权威来源。
pub(super) fn create(source: &Path, destination: &Path) -> Result<()> {
    let mut source_file = open_source(source)?;
    let manifest = Manifest {
        identifier: IDENTIFIER.into(),
        source: absolute_name(source)?,
        destination: absolute_name(destination)?,
        source_state: source_file
            .as_ref()
            .map(|file| file.metadata().map(|m| SourceState::from(&m)))
            .transpose()?,
    };
    let mut staging = Staging::new(destination);
    staging.discard_previous(&manifest)?;
    if backend::exists(destination)? {
        return Err(backend::io("checkpoint destination already exists"));
    }
    let mut marker = backend::private_options()
        .create_new(true)
        .write(true)
        .open(&staging.manifest)?;
    let result = prepare(
        &mut staging,
        &mut marker,
        &manifest,
        &mut source_file,
        source,
        destination,
    );
    drop(marker);
    match result {
        Ok(()) => staging.discard(staging.database_owned),
        Err(error) => {
            if let Err(cleanup) = staging.discard(staging.database_owned) {
                return Err(backend::io(format!(
                    "{error}; migration cleanup failed: {cleanup}"
                )));
            }
            Err(error)
        }
    }
}

fn prepare(
    staging: &mut Staging,
    marker: &mut File,
    manifest: &Manifest,
    source_file: &mut Option<File>,
    source: &Path,
    destination: &Path,
) -> Result<()> {
    write_manifest_line(marker, manifest)?;
    marker.sync_all()?;
    backend::sync_directory(backend::parent(&staging.temporary))?;
    let reserved = backend::private_options()
        .create_new(true)
        .write(true)
        .open(&staging.temporary)?;
    staging.database_owned = true;
    drop(reserved);
    let ready = build(&staging.temporary, source_file)?;
    verify_source(source, source_file.as_ref(), &manifest.source_state)?;
    write_manifest_line(marker, &ready)?;
    marker.sync_all()?;
    backend::sync_directory(backend::parent(&staging.temporary))?;
    if backend::exists(destination)? {
        return Err(backend::io(
            "checkpoint destination appeared during import",
        ));
    }
    std::fs::rename(&staging.temporary, destination)?;
    // rename 后的失败仍保留最终库；下次 open 直接验证并使用最终根。
    backend::sync_directory(backend::parent(destination))
}

fn build(path: &Path, source: &mut Option<File>) -> Result<Ready> {
    let (mut database, _) = EntityJournal::open(path)?;
    // 迁移中旧版本可能带有进程态；删除和最终压实都在临时库中完成。
    database
        .connection()
        .pragma_update(None, "secure_delete", true)
        .map_err(backend::io)?;
    let (records, source_sha256) = match source {
        Some(file) => import(&mut database, file)?,
        None => (0, Sha256::digest([]).to_vec()),
    };
    if records == 0 {
        database.append(&Snapshot::default())?;
    }
    // TODO：当前实体恢复仍物化全集；迁移 token 接收端保持分块写入。
    let snapshot = database.restore()?;
    let expected = (snapshot.sequence, snapshot.next_id);
    let mut persisted = crate::btw_persistence::persistent(&snapshot);
    drop(snapshot);
    // Archive imported sources before selective startup can leave them cold.
    super::register_appended_sources(&mut persisted)?;
    database.commit(&persisted)?;
    drop(persisted);
    database.clean_versions()?;
    // 清除早期快照及BTW清理留下的空闲页，随后截断历史WAL帧再发布。
    database
        .connection()
        .execute_batch("VACUUM")
        .map_err(backend::io)?;
    backend::checkpoint(&database)?;
    drop(database);
    backend::sync_file(path)?;
    let (reopened, snapshot) =
        backend::open_existing(path, EntityJournal::open)?;
    if (snapshot.sequence, snapshot.next_id) != expected {
        return Err(backend::io("migration root changed after reopen"));
    }
    drop(snapshot);
    backend::checkpoint(&reopened)?;
    drop(reopened);
    backend::sync_file(path)?;
    let root = backend::read_root(path)?;
    if (root.sequence, root.next_id) != expected {
        return Err(backend::io("migration durable root differs from import"));
    }
    Ok(Ready {
        root,
        records,
        source_sha256,
    })
}

fn import(
    database: &mut EntityJournal,
    file: &mut File,
) -> Result<(u64, Vec<u8>)> {
    let mut reader = BufReader::with_capacity(
        16 * 1024,
        Hashed {
            reader: file,
            digest: Sha256::new(),
        },
    );
    let mut records = 0;
    while skip_blank_lines(&mut reader)? {
        if !database.import_record(|sink| {
            import_entities::import_record(&mut reader, sink)
        })? {
            tracing::warn!(
                event = "journal_migration_truncated_tail",
                "旧日志尾部残片保持在来源文件中"
            );
            break;
        }
        records += 1;
    }
    Ok((records, reader.into_inner().digest.finalize().to_vec()))
}

fn skip_blank_lines(reader: &mut impl BufRead) -> Result<bool> {
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok(false);
        }
        let count = bytes
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
            .count();
        if count == 0 {
            return Ok(true);
        }
        reader.consume(count);
    }
}

struct Hashed<R> {
    reader: R,
    digest: Sha256,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let count = self.reader.read(bytes)?;
        self.digest.update(&bytes[..count]);
        Ok(count)
    }
}

fn verify_source(
    path: &Path,
    file: Option<&File>,
    expected: &Option<SourceState>,
) -> Result<()> {
    let current = open_source(path)?
        .as_ref()
        .map(|file| file.metadata().map(|m| SourceState::from(&m)))
        .transpose()?;
    let opened = file
        .map(|file| file.metadata().map(|m| SourceState::from(&m)))
        .transpose()?;
    if &current != expected || &opened != expected {
        return Err(backend::io("JSONL source changed during migration"));
    }
    Ok(())
}

fn open_source(path: &Path) -> Result<Option<File>> {
    match File::open(path) {
        Ok(file) => {
            if !file.metadata()?.is_file() {
                return Err(backend::io("JSONL source must be a regular file"));
            }
            Ok(Some(file))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn absolute_name(path: &Path) -> Result<Vec<u8>> {
    let name = path
        .file_name()
        .ok_or_else(|| backend::io("migration path has no file name"))?;
    Ok(backend::parent(path)
        .canonicalize()?
        .join(name)
        .as_os_str()
        .as_encoded_bytes()
        .to_vec())
}

fn validate_manifest(path: &Path, expected: &Manifest) -> Result<()> {
    regular_file(path)?;
    let mut bytes = Vec::new();
    BufReader::new(File::open(path)?)
        .take(HEADER_LIMIT + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() as u64 > HEADER_LIMIT || bytes.last() != Some(&b'\n') {
        return Err(backend::io("incomplete migration ownership identifier"));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .map_err(|error| backend::io(format!("migration manifest: {error}")))?;
    if manifest.identifier != IDENTIFIER
        || manifest.source != expected.source
        || manifest.destination != expected.destination
    {
        return Err(backend::io("migration ownership identifier mismatch"));
    }
    Ok(())
}

fn regular_file(path: &Path) -> Result<()> {
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(backend::io(format!(
            "migration artifact must be a regular file: {}",
            path.display()
        )));
    }
    Ok(())
}

fn write_manifest_line(file: &mut File, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *file, value)?;
    file.write_all(b"\n")?;
    file.flush()?;
    Ok(())
}

fn suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

#[cfg(test)]
mod tests;
