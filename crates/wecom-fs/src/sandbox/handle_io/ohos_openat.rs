//! ohos 后端：`rustix` 句柄相对 + 逐组件 `openat`，**不发起 `openat2`**。
//!
//! OpenHarmony 终端应用的 seccomp 对 `openat2`（syscall 437）直接杀进程
//! （`SIGSYS`），无法像 `ENOSYS` 那样回退。因此这里用「从根句柄逐组件
//! `O_PATH | O_NOFOLLOW | O_DIRECTORY` 下钻 + 最后一个组件 `O_NOFOLLOW`」
//! 重建 `RESOLVE_BENEATH` 的包含性保证。
//!
//! 设计约束见 `handle_io/mod.rs` 的模块文档：`rel` 已由 `Policy::check`
//! 解析为真实路径，因此本后端可以对符号链接与 `..` 直接 fail-closed。

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use ::cap_std::fs::Dir;
use rustix::fs::{
    AtFlags, Dir as RustixDir, DirEntry as RustixDirEntry, FileType, Mode, OFlags, Stat,
};

use super::{CreateNew, HandleMetadata, RawDirEntry};

/// 把 `rel` 拆成正常组件；遇到 `..` / 绝对路径 / Windows 前缀即拒绝。
///
/// `Policy::check` 产出的 `rel` 不含这些组件，出现即说明检查后被替换。
fn normal_components(rel: &Path) -> io::Result<Vec<&OsStr>> {
    let mut components = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(name) => components.push(name),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("路径包含不允许的组件: {}", rel.display()),
                ));
            }
        }
    }
    Ok(components)
}

/// 从根句柄逐组件下钻，返回「父目录句柄 + 最后一段文件名」。
///
/// `rel` 为空或只有 `.` 时，父目录就是根本身、最后一段是 `"."`。
/// 中间组件用 `O_PATH | O_NOFOLLOW | O_DIRECTORY`：符号链接与非目录都
/// 会以 `ENOTDIR` 失败（fail-closed）。
fn walk_parent<'a>(root: &Dir, rel: &'a Path) -> io::Result<(OwnedFd, &'a OsStr)> {
    let components = normal_components(rel)?;
    let Some((name, parents)) = components.split_last() else {
        return Ok((root.as_fd().try_clone_to_owned()?, OsStr::new(".")));
    };

    let mut current = root.as_fd().try_clone_to_owned()?;
    for parent in parents {
        current = open_dir_at(&current, parent)?;
    }
    Ok((current, name))
}

/// 以 `O_PATH | O_NOFOLLOW | O_DIRECTORY` 打开一个中间目录组件。
fn open_dir_at(dir: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)
}

/// 打开根句柄下的文件用于读取（最后一段 `O_NOFOLLOW`）。
pub(in crate::sandbox) fn open_read(dir: &Dir, rel: &Path) -> io::Result<File> {
    let (parent, name) = walk_parent(dir, rel)?;
    let fd = rustix::fs::openat(
        &parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

/// 在根句柄下独占新建文件（`O_EXCL` 保证已存在时报 `AlreadyExists`）。
pub(in crate::sandbox) fn create_new(dir: &Dir, rel: &Path, opts: &CreateNew) -> io::Result<File> {
    let (parent, name) = walk_parent(dir, rel)?;
    let fd = rustix::fs::openat(
        &parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(opts.mode),
    )?;
    Ok(File::from(fd))
}

/// 读取最后一段的元数据；最后一段是符号链接即拒绝（fail-closed）。
///
/// 返回 `None` 表示目标不存在（调用方决定是等价于 `NotFound` 还是交给后续
/// 系统调用产生同样的错误）。
fn stat_final(parent: &OwnedFd, name: &OsStr) -> io::Result<Option<Stat>> {
    match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("路径最后一段是符号链接: {}", name.to_string_lossy()),
                ));
            }
            Ok(Some(stat))
        }
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(errno) => Err(errno.into()),
    }
}

/// 列举根句柄下的目录项（过滤 `.` / `..`，与 `cap-std` 一致）。
pub(in crate::sandbox) fn read_dir(dir: &Dir, rel: &Path) -> io::Result<Vec<RawDirEntry>> {
    let (parent, name) = walk_parent(dir, rel)?;
    // `O_PATH` 句柄不能 `fdopendir`，这里必须用可读的目录 fd；即使 `name`
    // 是 `.` 也要从父句柄重新打开一次（根句柄本身是 `O_PATH`）。
    let fd = rustix::fs::openat(
        &parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    // `Dir::read_from` 会接管 fd；`statat` 兜底需要另一个句柄。
    let stat_fd = fd.try_clone()?;
    let entries = RustixDir::read_from(fd)?;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let raw_name = entry.file_name().to_bytes();
        if raw_name == b"." || raw_name == b".." {
            continue;
        }
        let (is_dir, is_file) = classify(&stat_fd, &entry);
        out.push(RawDirEntry {
            file_name: OsStr::from_bytes(raw_name).to_os_string(),
            is_dir,
            is_file,
        });
    }
    Ok(out)
}

/// `d_type` 已知时直接判定；`DT_UNKNOWN` 时用 `statat` 兜底。
fn classify(stat_fd: &OwnedFd, entry: &RustixDirEntry) -> (bool, bool) {
    match entry.file_type() {
        FileType::Directory => (true, false),
        FileType::RegularFile => (false, true),
        FileType::Unknown => {
            match rustix::fs::statat(stat_fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
                    FileType::Directory => (true, false),
                    FileType::RegularFile => (false, true),
                    _ => (false, false),
                },
                Err(_) => (false, false),
            }
        }
        _ => (false, false),
    }
}

/// 读取根句柄下的元数据（最后一段不跟随符号链接，遇符号链接即拒绝）。
#[cfg(unix)]
// `st_nlink` 的类型随架构与 rustix backend 变化（u32 / c_ulong），统一转 u64。
#[allow(clippy::useless_conversion)]
pub(in crate::sandbox) fn metadata(dir: &Dir, rel: &Path) -> io::Result<HandleMetadata> {
    let (parent, name) = walk_parent(dir, rel)?;
    let stat =
        stat_final(&parent, name)?.ok_or_else(|| io::Error::from(rustix::io::Errno::NOENT))?;
    Ok(HandleMetadata {
        is_file: FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
        nlink: u64::from(stat.st_nlink),
    })
}

/// `mkdir -p`：逐组件 `mkdirat`，已存在的目录继续下钻确认。
pub(in crate::sandbox) fn create_dir_all(dir: &Dir, rel: &Path, mode: u32) -> io::Result<()> {
    let components = normal_components(rel)?;
    if components.is_empty() {
        return Ok(());
    }

    let mut current = dir.as_fd().try_clone_to_owned()?;
    for name in components {
        match rustix::fs::mkdirat(&current, name, Mode::from_bits_truncate(mode)) {
            // 已存在：交给下一步的 `O_DIRECTORY` 确认它确实是目录。
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(err) => return Err(err.into()),
        }
        current = open_dir_at(&current, name)?;
    }
    Ok(())
}

/// 删除根句柄下的文件（最后一段是符号链接即拒绝，不删除链接本身）。
pub(in crate::sandbox) fn remove_file(dir: &Dir, rel: &Path) -> io::Result<()> {
    let (parent, name) = walk_parent(dir, rel)?;
    let _ = stat_final(&parent, name)?;
    rustix::fs::unlinkat(&parent, name, AtFlags::empty())?;
    Ok(())
}

/// 在（可能不同的）两个根句柄下改名（两侧最后一段都不得是符号链接）。
pub(in crate::sandbox) fn rename(
    dir: &Dir,
    from: &Path,
    to_dir: &Dir,
    to: &Path,
) -> io::Result<()> {
    let (from_parent, from_name) = walk_parent(dir, from)?;
    let (to_parent, to_name) = walk_parent(to_dir, to)?;
    let _ = stat_final(&from_parent, from_name)?;
    let _ = stat_final(&to_parent, to_name)?;
    rustix::fs::renameat(&from_parent, from_name, &to_parent, to_name)?;
    Ok(())
}
