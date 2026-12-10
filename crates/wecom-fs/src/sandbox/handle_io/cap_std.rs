//! 默认后端：直接转调 `cap-std`，非 ohos 平台的行为与历史版本逐字节一致。

use std::fs::File;
use std::io;
use std::path::Path;

use ::cap_std::fs::Dir;

use super::{CreateNew, RawDirEntry};

#[cfg(unix)]
use super::HandleMetadata;

/// 打开根句柄下的文件用于读取（`cap-std` 会跟随根内的符号链接）。
pub(in crate::sandbox) fn open_read(dir: &Dir, rel: &Path) -> io::Result<File> {
    dir.open(rel).map(|f| f.into_std())
}

/// 在根句柄下独占新建文件。
pub(in crate::sandbox) fn create_new(dir: &Dir, rel: &Path, opts: &CreateNew) -> io::Result<File> {
    let mut open_options = ::cap_std::fs::OpenOptions::new();
    open_options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use ::cap_std::fs::OpenOptionsExt;
        open_options.mode(opts.mode);
    }
    // Windows：句柄随后要对自己收紧 DACL（见 `io::restrict_to_owner`），
    // 因此需要 `WRITE_DAC`；创建者由访问检查隐式获得该权限。
    #[cfg(windows)]
    if let Some(access_mode) = opts.access_mode {
        use ::cap_std::fs::OpenOptionsExt;
        open_options.access_mode(access_mode);
    }
    #[cfg(not(unix))]
    let _ = opts.mode;

    dir.open_with(rel, &open_options).map(|f| f.into_std())
}

/// 列举根句柄下的目录项（过滤 `.` / `..`，与 `cap-std` 内部行为一致）。
pub(in crate::sandbox) fn read_dir(dir: &Dir, rel: &Path) -> io::Result<Vec<RawDirEntry>> {
    let read_dir = dir.read_dir(rel)?;
    Ok(read_dir
        .flatten()
        .map(|entry| {
            let file_type = entry.file_type().ok();
            RawDirEntry {
                file_name: entry.file_name(),
                is_dir: file_type.as_ref().is_some_and(|t| t.is_dir()),
                is_file: file_type.as_ref().is_some_and(|t| t.is_file()),
            }
        })
        .collect())
}

/// 读取根句柄下的元数据（`cap-std` 语义：跟随符号链接）。
#[cfg(unix)]
pub(in crate::sandbox) fn metadata(dir: &Dir, rel: &Path) -> io::Result<HandleMetadata> {
    use ::cap_std::fs::MetadataExt;

    let md = dir.metadata(rel)?;
    Ok(HandleMetadata {
        is_file: md.is_file(),
        nlink: md.nlink(),
    })
}

/// `mkdir -p`：逐组件创建目录（`recursive(true)` 对已存在目录是 no-op）。
pub(in crate::sandbox) fn create_dir_all(dir: &Dir, rel: &Path, mode: u32) -> io::Result<()> {
    let mut builder = ::cap_std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use ::cap_std::fs::DirBuilderExt;
        builder.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;

    dir.create_dir_with(rel, &builder)
}

/// 删除根句柄下的文件。
pub(in crate::sandbox) fn remove_file(dir: &Dir, rel: &Path) -> io::Result<()> {
    dir.remove_file(rel)
}

/// 在（可能不同的）两个根句柄下改名。
pub(in crate::sandbox) fn rename(
    dir: &Dir,
    from: &Path,
    to_dir: &Dir,
    to: &Path,
) -> io::Result<()> {
    dir.rename(from, to_dir, to)
}
