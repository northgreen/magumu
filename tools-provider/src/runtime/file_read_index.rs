//! 按需行索引：每个工具实例至多16个来源、每来源128个坐标。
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
        let source = self.sources.remove(index).expect("已定位来源");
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
        let positions =
            &mut self.sources.back_mut().expect("已建立来源").positions;
        if let Err(index) = positions.binary_search_by_key(&line, |p| p.0) {
            positions.insert(index, (line, byte));
            if positions.len() > POSITIONS {
                positions.remove(0);
            }
        }
    }
}
