//! 通过目录句柄查询卷和文件索引；句柄只在本次核验内存活。
use super::{Failure, FileIdentity, Path, Result, command};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
#[derive(Default)]
struct Information {
    attributes: u32,
    creation: FileTime,
    access: FileTime,
    write: FileTime,
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

// SAFETY: handle 与 information 由调用方提供并在调用期间有效；调用处核对句柄来源。
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(
        handle: *mut std::ffi::c_void,
        information: *mut Information,
    ) -> i32;
}

pub(in super::super) fn file_identity(path: &Path) -> Result<FileIdentity> {
    let metadata = std::fs::symlink_metadata(path).map_err(command::io)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Failure::NotManaged);
    }
    // BACKUP_SEMANTICS 允许打开目录；OPEN_REPARSE_POINT 拒绝跟随替换链接。
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .map_err(command::io)?;
    let mut information = Information::default();
    // SAFETY: 句柄在调用期间有效，输出布局匹配 BY_HANDLE_FILE_INFORMATION。
    let result = unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), &mut information)
    };
    if result == 0 {
        return Err(command::io(std::io::Error::last_os_error()));
    }
    if information.attributes & 0x400 != 0 {
        return Err(Failure::NotManaged);
    }
    Ok(FileIdentity {
        volume: information.volume.into(),
        index: (u64::from(information.index_high) << 32)
            | u64::from(information.index_low),
        creation: super::creation(&metadata),
    })
}
