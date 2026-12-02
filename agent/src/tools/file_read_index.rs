//! 工具实例拥有的按需行定位：最多16个来源，每个来源128个坐标。
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

const SOURCES: usize = 16;
const POSITIONS: usize = 128;

#[derive(Default)]
pub(super) struct LineIndex {
    sources: VecDeque<Source>,
}

struct Source {
    path: PathBuf,
    version: String,
    positions: Vec<(u64, u64)>,
}

impl LineIndex {
    /// 仅复用同一路径和文件版本；触达时淘汰旧身份，授权由调用边缘执行。
    pub(super) fn nearest(
        &mut self,
        path: &Path,
        version: &str,
        target: u64,
    ) -> (u64, u64) {
        self.sources
            .retain(|source| source.path != path || source.version == version);
        let Some(index) = self.sources.iter().position(|source| {
            source.path == path && source.version == version
        }) else {
            return (1, 0);
        };
        let source = self.sources.remove(index).unwrap();
        let position = source
            .positions
            .iter()
            .rev()
            .find(|(line, _)| *line <= target)
            .copied()
            .unwrap_or((1, 0));
        self.sources.push_back(source);
        position
    }

    /// 只保存实际请求到达的行首，向量容量上限约64KiB加路径和版本。
    pub(super) fn remember(
        &mut self,
        path: &Path,
        version: &str,
        line: u64,
        byte: u64,
    ) {
        if line == 1 || path.as_os_str().len() > 4096 {
            return;
        }
        self.nearest(path, version, line);
        if self.sources.back().is_none_or(|source| source.path != path) {
            if self.sources.len() == SOURCES {
                self.sources.pop_front();
            }
            self.sources.push_back(Source {
                path: path.to_path_buf(),
                version: version.into(),
                positions: Vec::new(),
            });
        }
        let positions = &mut self.sources.back_mut().unwrap().positions;
        if let Err(index) = positions.binary_search_by_key(&line, |p| p.0) {
            positions.insert(index, (line, byte));
            if positions.len() > POSITIONS {
                positions.remove(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn bounded_positions_keep_predecessors_and_invalidate_identity(
            points in prop::collection::vec(2u64..100_000, 1..400),
            target in 1u64..100_000,
            stamp in "[a-z]{8,20}",
        ) {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("source");
            let mut index = LineIndex::default();
            for line in points {
                index.remember(&path, &stamp, line, line * 8);
            }
            let (line, byte) = index.nearest(&path, &stamp, target);
            prop_assert!(line <= target);
            prop_assert!(line == 1 || byte == line * 8);
            prop_assert!(index.sources[0].positions.len() <= POSITIONS);
            let changed = format!("{stamp}-changed");
            prop_assert_eq!(index.nearest(&path, &changed, target), (1, 0));
            prop_assert!(index.sources.is_empty());
        }
    }

    #[test]
    fn sources_evict_oldest_and_release_with_the_owner() {
        let root = tempfile::tempdir().unwrap();
        let mut index = LineIndex::default();
        let stamp = root.path().to_string_lossy();
        for source in 0..SOURCES + 3 {
            index.remember(
                &root.path().join(source.to_string()),
                &stamp,
                2,
                source as u64 + 1,
            );
        }
        assert_eq!(index.sources.len(), SOURCES);
        assert_eq!(index.nearest(&root.path().join("0"), &stamp, 2), (1, 0));
        let owner = std::rc::Rc::new(index);
        let weak = std::rc::Rc::downgrade(&owner);
        drop(owner);
        assert!(weak.upgrade().is_none());
    }
}
