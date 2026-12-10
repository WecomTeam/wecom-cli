//! 句柄相对 I/O 后端：把 `wecom-fs` 用到的 7 类原语抽象成可切换实现。
//!
//! ## 为什么存在
//!
//! OpenHarmony 终端应用的 seccomp 会直接杀死发起 `openat2` 的进程
//! （`SIGSYS`，无法捕获、无法回退）。`cap-std` 在 `target_os = "linux"` 上
//! 一律使用 `openat2` + `RESOLVE_BENEATH`，因此在 ohos 上必须换成
//! 「逐组件 `openat`」的等价实现。默认平台继续使用 `cap-std`，行为零变化。
//!
//! ## 证明责任
//!
//! | 原语 | 唯一保证 |
//! | --- | --- |
//! | [`open_read`] | 打开的是根句柄下、`Policy::check` 已解析的那一个文件 |
//! | [`create_new`] | 新建成功即独占（`O_EXCL`），已存在时报 `AlreadyExists` |
//! | [`read_dir`] | 列举的是根句柄下的目录，条目不包含 `.` / `..` |
//! | [`metadata`] | 只回答 `is_file` / `nlink`（供 `atomic_write` 的硬链接断言） |
//! | [`create_dir_all`] | 逐组件创建目录；途中遇到文件 / 符号链接即失败 |
//! | [`remove_file`] | 删除的是根句柄下的那一个名字 |
//! | [`rename`] | 两侧都在各自根句柄下完成改名 |
//!
//! 两个后端都不做策略判定：路径是否允许由 `Policy::check` 回答，
//! `rel` 已经是 `real.strip_prefix(pinned)` 的结果。
//!
//! ## ohos 与 cap-std 的差异（ohos 更严格）
//!
//! | 场景 | cap-std（`openat2` + `RESOLVE_BENEATH`） | `ohos_openat` |
//! | --- | --- | --- |
//! | 根内符号链接组件 | 跟随（不逃出根即可） | 拒绝（`O_NOFOLLOW` → `ENOTDIR` / `ELOOP`） |
//! | `..` 组件 | 允许（不逃出根即可） | 拒绝（`InvalidInput`） |
//! | 绝对路径 | 拒绝 | 拒绝 |
//! | 逃出根 | 内核拒绝 | 不可能发生（逐组件 + 句柄相对） |
//!
//! 理由：`rel` 来自 `Policy::check` 的 `resolve_real_path`（已跟随符号链接），
//! 合法路径不含符号链接与 `..`；遇到即说明检查后被替换，拒绝是正确行为。
//! `read_dir` 在 `d_type` 为 `DT_UNKNOWN` 时用 `statat` 兜底，比 `cap-std`
//! 直接留空更准确；这是唯一的「更宽松」差异，且不涉及路径解析。
//!
//! ## 编译门禁
//!
//! - 运行时只有 `target_env = "ohos"` 走 `ohos_openat`；
//! - `cfg(test)` 且 `target_os = "linux"` 时两个后端都编译，等价性测试直接
//!   对照两者（`OFlags::PATH` 只有 linux 内核提供，macOS 测试构建不编译它）；
//! - Windows 与 macOS 只编译 `cap_std`。

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::Path;

use ::cap_std::fs::Dir;

#[cfg_attr(all(target_env = "ohos", not(test)), allow(dead_code))]
pub(in crate::sandbox) mod cap_std;
#[cfg(any(target_env = "ohos", all(test, target_os = "linux")))]
pub(in crate::sandbox) mod ohos_openat;

#[cfg(not(any(target_env = "ohos", all(test, target_os = "linux"))))]
use self::cap_std as imp;
#[cfg(any(target_env = "ohos", all(test, target_os = "linux")))]
use self::ohos_openat as imp;

/// 新建文件的选项（`wecom-fs` 只有 `write + create_new` 这一种写打开形态，
/// 因此这里不镜像 `cap_std::fs::OpenOptions` 的完整字段）。
pub(super) struct CreateNew {
    /// Unix 创建模式（0o600 / 0o644 等）；非 Unix 后端不使用。
    pub mode: u32,
    /// Windows 需要的 `access_mode`（`GENERIC_WRITE | WRITE_DAC`）。
    #[cfg(windows)]
    pub access_mode: Option<u32>,
}

/// 句柄相对元数据（只覆盖 `atomic_write` 发布前断言用到的两项）。
#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
pub(super) struct HandleMetadata {
    pub is_file: bool,
    pub nlink: u64,
}

/// 目录项：后端已解析好类型，`io.rs` 只负责拼路径。
#[derive(Debug)]
pub(super) struct RawDirEntry {
    pub file_name: OsString,
    pub is_dir: bool,
    pub is_file: bool,
}

/// 打开根句柄下的文件用于读取。
pub(super) fn open_read(dir: &Dir, rel: &Path) -> io::Result<File> {
    imp::open_read(dir, rel)
}

/// 在根句柄下独占新建文件。
pub(super) fn create_new(dir: &Dir, rel: &Path, opts: &CreateNew) -> io::Result<File> {
    imp::create_new(dir, rel, opts)
}

/// 列举根句柄下的目录项（不含 `.` / `..`）。
pub(super) fn read_dir(dir: &Dir, rel: &Path) -> io::Result<Vec<RawDirEntry>> {
    imp::read_dir(dir, rel)
}

/// 读取根句柄下的元数据（仅 Unix：硬链接断言只在 Unix 存在）。
#[cfg(unix)]
pub(super) fn metadata(dir: &Dir, rel: &Path) -> io::Result<HandleMetadata> {
    imp::metadata(dir, rel)
}

/// `mkdir -p`：逐组件创建目录。
pub(super) fn create_dir_all(dir: &Dir, rel: &Path, mode: u32) -> io::Result<()> {
    imp::create_dir_all(dir, rel, mode)
}

/// 删除根句柄下的文件。
pub(super) fn remove_file(dir: &Dir, rel: &Path) -> io::Result<()> {
    imp::remove_file(dir, rel)
}

/// 在（可能不同的）两个根句柄下改名。
pub(super) fn rename(dir: &Dir, from: &Path, to_dir: &Dir, to: &Path) -> io::Result<()> {
    imp::rename(dir, from, to_dir, to)
}
