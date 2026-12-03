//! 终端唯一持有Kitty协议、传输缓存与删除权；显示故障只保留元数据。
use super::geometry::Placement;
use crate::configuration::{ImageProtocol, ImageSettings};
use magumu_orchestration::AttachmentStore;
use ratatui::{Frame, layout::Size};
use ratatui_image::{
    Image,
    protocol::{Protocol, kitty::Kitty},
};
use std::{collections::BTreeMap, io::Write};
use tokio::sync::{mpsc, watch};
thread_local! {
    static OWNED: std::cell::RefCell<std::collections::BTreeSet<u32>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

/// panic hook和正常恢复共用本Terminal的签发ID集合，先释放再离开备用屏幕。
pub(crate) fn cleanup(out: &mut impl Write) {
    OWNED.with(|owned| {
        for id in std::mem::take(&mut *owned.borrow_mut()) {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\");
        }
    });
    let _ = out.flush();
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    digest: String,
    mime: String,
    bytes: u64,
    width: u32,
    height: u32,
    columns: u16,
    rows: u16,
}
impl Key {
    fn new(place: &Placement) -> Self {
        Self {
            digest: place.image.digest.clone(),
            mime: place.image.mime.clone(),
            bytes: place.image.bytes,
            width: place.image.width,
            height: place.image.height,
            columns: place.area.width,
            rows: place.area.height,
        }
    }
}
struct Entry {
    protocol: Protocol,
    id: u32,
    charge: usize,
}
type Prepared = (Key, Result<Entry, String>);

pub(crate) struct Graphics {
    settings: ImageSettings,
    enabled: bool,
    cell: (u16, u16),
    cache: BTreeMap<Key, Result<Entry, String>>,
    worker: Option<tokio::task::JoinHandle<()>>,
    completed: mpsc::Receiver<Vec<Prepared>>,
    sender: mpsc::Sender<Vec<Prepared>>,
    changed: watch::Sender<u64>,
    next_id: u32,
    live_ids: Vec<u32>,
    used: BTreeMap<Key, u64>,
    epoch: u64,
    pub(crate) store: Option<AttachmentStore>,
}
impl Graphics {
    /// 与 TerminalClient 共用冻结入口，配置和附件仓库来自同一次 UI 初始化。
    pub(crate) fn for_ui(ui: &crate::Ui) -> Self {
        let mut graphics = Self::new(ui.image_settings.clone());
        graphics.store = ui.image_store.clone();
        graphics
    }
    /// 备用屏幕和raw模式已启用、输入事件流尚未启动时执行一次有界查询。
    pub(crate) fn detect(&mut self) {
        if !self.enabled
            || !matches!(self.settings.protocol, ImageProtocol::Auto)
        {
            return;
        }
        use ratatui_image::picker::cap_parser::QueryStdioOptions;
        use ratatui_image::picker::{Capability, Picker, ProtocolType};
        let options = QueryStdioOptions {
            timeout: std::time::Duration::from_millis(u64::from(
                self.settings.probe_timeout_ms,
            )),
            ..Default::default()
        };
        match Picker::from_query_stdio_with_options(options) {
            Ok(picker)
                if picker.protocol_type() == ProtocolType::Kitty
                    && picker.capabilities().contains(&Capability::Kitty) =>
            {
                let size = picker.font_size();
                self.cell = (size.width, size.height);
            }
            _ => self.enabled = false,
        }
    }
    pub(crate) fn new(settings: ImageSettings) -> Self {
        let enabled = enabled(settings.protocol);
        let cell = crossterm::terminal::window_size()
            .ok()
            .and_then(|size| {
                let w = size.width.checked_div(size.columns)?;
                let h = size.height.checked_div(size.rows)?;
                (w > 0 && h > 0).then_some((w, h))
            })
            .unwrap_or((10, 20));
        let (sender, completed) = mpsc::channel(1);
        let (changed, _) = watch::channel(0);
        Self {
            settings,
            enabled,
            cell,
            cache: BTreeMap::new(),
            worker: None,
            sender,
            completed,
            changed,
            next_id: {
                use std::hash::BuildHasher;
                std::collections::hash_map::RandomState::new()
                    .hash_one(std::process::id()) as u32
            },
            live_ids: Vec::new(),
            used: BTreeMap::new(),
            epoch: 0,
            store: None,
        }
    }
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
    /// 一个实际计算名额，最多8张可见图片；paint永远只用已成功的协议。
    pub(crate) fn prepare(&mut self, places: &[Placement]) {
        if !self.enabled {
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        for place in places.iter().take(8) {
            self.used.insert(Key::new(place), self.epoch);
        }
        while let Ok(results) = self.completed.try_recv() {
            for (key, entry) in results {
                if let Ok(entry) = &entry {
                    self.live_ids.push(entry.id);
                    OWNED.with(|owned| owned.borrow_mut().insert(entry.id));
                }
                self.cache.insert(key, entry);
            }
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return;
        }
        self.worker.take();
        let mut jobs = BTreeMap::new();
        let mut charge = self
            .cache
            .values()
            .filter_map(|entry| entry.as_ref().ok())
            .map(|entry| entry.charge)
            .sum::<usize>();
        for place in places.iter().take(8) {
            let key = Key::new(place);
            if self.cache.contains_key(&key) || jobs.contains_key(&key) {
                continue;
            }
            let cost = estimate(place, self.cell);
            if charge.saturating_add(cost) > self.settings.cache_bytes {
                continue;
            }
            charge += cost;
            self.next_id = self.next_id.wrapping_add(1).max(100);
            jobs.insert(key, (place.clone(), self.next_id, cost));
        }
        if jobs.is_empty() {
            return;
        }
        let tx = self.sender.clone();
        let changed = self.changed.clone();
        let cell = self.cell;
        let limit = self.settings.preview_pixels;
        let store = self.store.clone();
        self.worker = Some(tokio::task::spawn_local(async move {
            let mut results = Vec::with_capacity(jobs.len());
            for (key, (place, id, charge)) in jobs {
                let entry = match &store {
                    Some(store) => {
                        prepare_from_store(
                            store, &place, id, charge, cell, limit,
                        )
                        .await
                    }
                    None => {
                        prepare_image(&place, id, charge, cell, limit).await
                    }
                };
                results.push((key, entry));
            }
            if tx.send(results).await.is_ok() {
                changed.send_modify(|revision| {
                    *revision = revision.wrapping_add(1)
                });
            }
        }));
    }
    pub(crate) fn paint(
        &self,
        frame: &mut Frame,
        places: &[Placement],
        fallback: ratatui::style::Style,
    ) {
        if !self.enabled {
            return;
        }
        for place in places.iter().take(8) {
            match self.cache.get(&Key::new(place)) {
                Some(Ok(entry)) => {
                    frame
                        .render_widget(Image::new(&entry.protocol), place.area);
                }
                entry => {
                    let label = if entry.is_some() {
                        "图片预览不可用"
                    } else {
                        "图片预览等待预算或后台准备"
                    };
                    frame.render_widget(
                        ratatui::widgets::Paragraph::new(label).style(fallback),
                        place.area,
                    );
                }
            }
        }
    }
    /// 隐藏图片保留有界缓存，placeholder随普通文本擦除；预算紧张才删除数据。
    pub(crate) fn prune(&mut self, places: &[Placement], out: &mut impl Write) {
        let needed = places
            .iter()
            .take(8)
            .filter(|place| !self.cache.contains_key(&Key::new(place)))
            .map(|place| estimate(place, self.cell))
            .fold(0usize, usize::saturating_add);
        let mut charge = self
            .cache
            .values()
            .filter_map(|e| e.as_ref().ok())
            .map(|entry| entry.charge)
            .sum::<usize>();
        while self.cache.len() > 64
            || charge.saturating_add(needed) > self.settings.cache_bytes
        {
            let victim = self
                .cache
                .keys()
                .filter(|key| {
                    !places.iter().take(8).any(|place| Key::new(place) == **key)
                })
                .min_by_key(|key| self.used.get(*key).copied().unwrap_or(0))
                .cloned();
            let Some(key) = victim else { break };
            self.used.remove(&key);
            if let Some(Ok(entry)) = self.cache.remove(&key) {
                charge = charge.saturating_sub(entry.charge);
                self.delete(entry.id, out);
            }
        }
        self.used.retain(|key, _| self.cache.contains_key(key));
    }
    fn delete(&mut self, id: u32, out: &mut impl Write) {
        // 大写I同时释放图像数据，只删除本Terminal签发的ID。
        if OWNED.with(|owned| owned.borrow_mut().remove(&id)) {
            let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\");
        }
        self.live_ids.retain(|live| *live != id);
    }
    pub(crate) async fn finish(&mut self) {
        // 先关闭接收端，唤醒可能阻塞在满队列上的编码线程。
        // close仍允许排空已接收批次；未送达结果从未绘制，不签发终端责任。
        self.completed.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
        while let Ok(results) = self.completed.try_recv() {
            for (_, entry) in results {
                if let Ok(entry) = entry {
                    self.live_ids.push(entry.id);
                }
            }
        }
    }
}
impl Drop for Graphics {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        for id in self.live_ids.clone() {
            self.delete(id, &mut out);
        }
        let _ = out.flush();
    }
}

fn enabled(protocol: ImageProtocol) -> bool {
    match protocol {
        ImageProtocol::Disabled => false,
        ImageProtocol::Kitty => true,
        ImageProtocol::Auto => {
            std::env::var("TERM").is_ok_and(|term| term == "xterm-kitty")
                && std::env::var_os("KITTY_WINDOW_ID").is_some()
                && std::env::var_os("TMUX").is_none()
                && std::env::var_os("SSH_CONNECTION").is_none()
        }
    }
}
fn estimate(place: &Placement, cell: (u16, u16)) -> usize {
    // RGBA+base64+转义串副本保守收费，图像原始解码最多64MiB且只有一个工作名额。
    usize::from(place.area.width)
        .saturating_mul(usize::from(cell.0))
        .saturating_mul(usize::from(place.area.height))
        .saturating_mul(usize::from(cell.1))
        .saturating_mul(24)
        .saturating_add(4096)
}
async fn prepare_image(
    place: &Placement,
    id: u32,
    charge: usize,
    cell: (u16, u16),
    limit: u32,
) -> Result<Entry, String> {
    let store = AttachmentStore::user().map_err(|error| error.to_string())?;
    prepare_from_store(&store, place, id, charge, cell, limit).await
}
async fn prepare_from_store(
    store: &AttachmentStore,
    place: &Placement,
    id: u32,
    charge: usize,
    cell: (u16, u16),
    limit: u32,
) -> Result<Entry, String> {
    let bytes = store
        .read(&place.image)
        .await
        .map_err(|error| error.to_string())?;
    let area = (place.area.width, place.area.height);
    // core租约留在LocalSet；单名额工作链等待解码线程退出后再推进。
    tokio::task::spawn_blocking(move || {
        prepare_bytes(bytes, area, id, charge, cell, limit)
    })
    .await
    .map_err(|error| format!("图片预览任务失败：{error}"))?
}
fn prepare_bytes(
    bytes: Vec<u8>,
    area: (u16, u16),
    id: u32,
    charge: usize,
    cell: (u16, u16),
    limit: u32,
) -> Result<Entry, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|error| error.to_string())?;
    let width = (u32::from(area.0) * u32::from(cell.0)).min(image.width());
    let height = (u32::from(area.1) * u32::from(cell.1)).min(image.height());
    let scale = (f64::from(limit) / (f64::from(width) * f64::from(height)))
        .sqrt()
        .min(1.0);
    let image = image.thumbnail(
        (f64::from(width) * scale) as u32,
        (f64::from(height) * scale) as u32,
    );
    let size = Size::new(
        image.width().div_ceil(u32::from(cell.0)) as u16,
        image.height().div_ceil(u32::from(cell.1)) as u16,
    );
    let kitty = Kitty::new(image, size, id, false, false)
        .map_err(|error| error.to_string())?;
    Ok(Entry {
        protocol: Protocol::Kitty(kitty),
        id,
        charge,
    })
}

#[cfg(test)]
mod tests;
