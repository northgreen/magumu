//! Explicit platform gate; unsupported hosts keep the optional terminal disabled.
use std::sync::{Arc, Mutex};
pub(super) struct Session {
    pub screen: Arc<Mutex<vt100::Parser>>,
}
impl Session {
    pub fn spawn(
        _: &[String],
        _: u16,
        _: u16,
        _: usize,
        _: tokio::sync::watch::Sender<u64>,
    ) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "interactive PTY terminal currently requires Unix",
        ))
    }
    pub fn pid(&self) -> u32 {
        0
    }
    pub fn has_exited(&mut self) -> std::io::Result<bool> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub fn write(&self, _: Vec<u8>) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub fn resize(&self, _: u16, _: u16) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
