//! 内容块归对应元数据记录所有；回收时一并删除。
use super::*;
use crate::network_audit::{
    BodyPage, BodyPart, CaptureMode, Direction, Purpose,
};
impl Store {
    pub fn captures(&self, purpose: Purpose) -> bool {
        self.settings.capture.enabled
            && self.settings.capture.purposes.contains(&purpose)
    }
    pub fn capture_mode(&self) -> CaptureMode {
        self.settings.capture.mode
    }
    pub fn register_secret(&mut self, secret: String) -> Result<(), Failure> {
        if secret.is_empty() || secret.len() > 4096 {
            return Err(Failure::InvalidMetadata);
        }
        let mut secrets = self.secrets.write().map_err(|_| Failure::Storage)?;
        if secrets.contains(&secret) {
            return Ok(());
        }
        if secrets.len() >= 1024 {
            return Err(Failure::Capacity);
        }
        secrets.push(secret);
        Ok(())
    }
    pub fn capture_stream(
        &mut self,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> Result<(), Failure> {
        let purpose =
            self.records.get(&id).ok_or(Failure::Stale)?.start.purpose;
        let (value, secrets) =
            match crate::network_audit::stream_capture::assemble(
                purpose, &frames,
            ) {
                Ok(value) => value,
                Err(failure) => {
                    self.content_gap(id)?;
                    return Err(failure);
                }
            };
        let bytes =
            serde_json::to_vec(&value).map_err(|_| Failure::InvalidMetadata)?;
        self.capture_inner(id, Direction::Response, &bytes, &secrets)
    }
    pub fn capture(
        &mut self,
        id: u64,
        direction: Direction,
        bytes: &[u8],
    ) -> Result<(), Failure> {
        self.capture_inner(id, direction, bytes, &[])
    }
    fn capture_inner(
        &mut self,
        id: u64,
        direction: Direction,
        bytes: &[u8],
        extra: &[String],
    ) -> Result<(), Failure> {
        let record = self.records.get(&id).ok_or(Failure::Stale)?;
        if !self.captures(record.start.purpose) {
            return Ok(());
        }
        let projected = if self.capture_mode() == CaptureMode::Body {
            let mut secrets =
                self.secrets.read().map_err(|_| Failure::Storage)?.clone();
            secrets.extend_from_slice(extra);
            crate::network_audit::content::project_body(
                bytes,
                record.start.purpose,
                &secrets,
            )
        } else {
            crate::network_audit::content::project(bytes)
        };
        let json = match projected {
            Ok(json) => json,
            Err(failure) => {
                self.content_gap(id)?;
                return Err(failure);
            }
        };
        self.save_projection(id, direction, &json)
    }
    fn save_projection(
        &mut self,
        id: u64,
        direction: Direction,
        json: &str,
    ) -> Result<(), Failure> {
        let record = self.records.get(&id).ok_or(Failure::Stale)?;
        let total: u64 = self.records.values().map(|r| r.body_bytes).sum();
        let parts = json.len().div_ceil(15997).max(1) as u32;
        if record.body_parts + parts > 256
            || record.body_bytes + json.len() as u64
                > self.settings.capture.max_bytes
            || total + json.len() as u64 > self.settings.capture.max_total_bytes
        {
            self.content_gap(id)?;
            return Err(Failure::Capacity);
        }
        let mut index = record.body_parts;
        let mut offset = 0;
        while offset < json.len() {
            let mut end = (offset + 16000).min(json.len());
            while !json.is_char_boundary(end) {
                end -= 1;
            }
            let part = BodyPart {
                mode: self.capture_mode(),
                index,
                direction,
                json: json[offset..end].to_owned(),
            };
            if self.write_part(id, &part).is_err() {
                self.content_gap(id)?;
                return Err(Failure::Storage);
            }
            offset = end;
            index += 1;
        }
        let record = self.records.get_mut(&id).ok_or(Failure::Stale)?;
        record.body_parts = index;
        record.body_bytes += json.len() as u64;
        let record = record.clone();
        if self.persist(&record).is_err() {
            self.content_gap(id)?;
            return Err(Failure::Storage);
        }
        Ok(())
    }
    pub fn content_gap(&mut self, id: u64) -> Result<(), Failure> {
        let record = self.records.get_mut(&id).ok_or(Failure::Stale)?;
        record.content_gap = true;
        record.gap = true;
        self.gaps = self.gaps.saturating_add(1);
        let record = record.clone();
        self.persist(&record)
    }
    fn write_part(&mut self, id: u64, part: &BodyPart) -> Result<(), Failure> {
        let Some(root) = &self.root else {
            self.bodies.insert((id, part.index), part.clone());
            return Ok(());
        };
        let parent = root.join("bodies");
        private_directory(&parent)?;
        let directory = parent.join(id.to_string());
        private_directory(&directory)?;
        let bytes = serde_json::to_vec(part).map_err(|_| Failure::Storage)?;
        let mut file =
            private_file(&directory.join(part.index.to_string()), true)?;
        file.write_all(&bytes).map_err(|_| Failure::Storage)?;
        file.sync_all().map_err(|_| Failure::Storage)?;
        #[cfg(unix)]
        {
            File::open(directory)
                .and_then(|file| file.sync_all())
                .map_err(|_| Failure::Storage)?;
            File::open(parent)
                .and_then(|file| file.sync_all())
                .map_err(|_| Failure::Storage)?;
        }
        Ok(())
    }
    pub fn body(&mut self, id: u64, index: u32) -> Result<BodyPage, Failure> {
        self.prune(false)?;
        let record = self.records.get(&id).cloned().ok_or(Failure::Stale)?;
        if index >= record.body_parts {
            return Ok(BodyPage {
                part: None,
                next: None,
                gap: record.content_gap,
            });
        }
        let part = match self.read_part(id, index) {
            Ok(part) => part,
            Err(failure) => {
                self.content_gap(id)?;
                return Err(failure);
            }
        };
        Ok(BodyPage {
            part: Some(part),
            gap: record.content_gap,
            next: (index + 1 < record.body_parts).then_some(index + 1),
        })
    }
    fn read_part(&self, id: u64, index: u32) -> Result<BodyPart, Failure> {
        let part: BodyPart = if let Some(root) = &self.root {
            let path = root
                .join("bodies")
                .join(id.to_string())
                .join(index.to_string());
            let metadata =
                fs::symlink_metadata(&path).map_err(|_| Failure::Storage)?;
            if !metadata.file_type().is_file() || metadata.len() > 32768 {
                return Err(Failure::Storage);
            }
            let _secure = private_file(&path, false)?;
            let bytes = fs::read(path).map_err(|_| Failure::Storage)?;
            serde_json::from_slice(&bytes).map_err(|_| Failure::Storage)?
        } else {
            self.bodies
                .get(&(id, index))
                .cloned()
                .ok_or(Failure::Storage)?
        };
        if part.index != index || part.json.len() > 16000 {
            return Err(Failure::Storage);
        }
        Ok(part)
    }
}
