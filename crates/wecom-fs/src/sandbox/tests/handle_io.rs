//! ## 模块摘要：handle_io（ohos 句柄相对后端与 cap-std 的等价性 / 对抗性）
//!
//! ### 关键接口
//! - [`Backend`] — 把两个后端的 7 个原语收敛成同一组函数指针，逐用例对照
//! - `cap_std::*` / `ohos_openat::*` — 被对照的实现（仅 linux 测试构建）
//!
//! ### 关键分支与异常路径
//! - 等价性：同一棵临时目录树，两后端结果必须一致（条目集合 / 错误 kind / 权限）
//! - 对抗性：ohos 后端必须拒绝符号链接、`..`、绝对路径（fail-closed）
//! - 并发 `create_new`：只有一个成功，其余 `AlreadyExists`
//!
//! ### 上下游交互
//! - 上游：`sandbox::io` 的 9 处调用点
//! - 下游：`cap-std`（默认）与 `rustix`（ohos）

use std::collections::BTreeSet;
use std::fs as stdfs;
use std::fs::File;
use std::io;
use std::path::Path;

use ::cap_std::fs::Dir;
use tempfile::TempDir;

use crate::sandbox::handle_io::{
    CreateNew, HandleMetadata, RawDirEntry, cap_std as cap_backend, ohos_openat as ohos_backend,
};

/// 两个后端的一致入口：字段类型即原语签名，便于同一断言跑两遍。
#[derive(Clone, Copy)]
struct Backend {
    name: &'static str,
    open_read: fn(&Dir, &Path) -> io::Result<File>,
    create_new: fn(&Dir, &Path, &CreateNew) -> io::Result<File>,
    read_dir: fn(&Dir, &Path) -> io::Result<Vec<RawDirEntry>>,
    metadata: fn(&Dir, &Path) -> io::Result<HandleMetadata>,
    create_dir_all: fn(&Dir, &Path, u32) -> io::Result<()>,
    remove_file: fn(&Dir, &Path) -> io::Result<()>,
    rename: fn(&Dir, &Path, &Dir, &Path) -> io::Result<()>,
}

fn backends() -> [Backend; 2] {
    [
        Backend {
            name: "cap_std",
            open_read: cap_backend::open_read,
            create_new: cap_backend::create_new,
            read_dir: cap_backend::read_dir,
            metadata: cap_backend::metadata,
            create_dir_all: cap_backend::create_dir_all,
            remove_file: cap_backend::remove_file,
            rename: cap_backend::rename,
        },
        Backend {
            name: "ohos_openat",
            open_read: ohos_backend::open_read,
            create_new: ohos_backend::create_new,
            read_dir: ohos_backend::read_dir,
            metadata: ohos_backend::metadata,
            create_dir_all: ohos_backend::create_dir_all,
            remove_file: ohos_backend::remove_file,
            rename: ohos_backend::rename,
        },
    ]
}

/// 把临时目录钉成根句柄（测试用 ambient 打开，与 `io::acquire` 同路径）。
fn pin(path: &Path) -> Dir {
    Dir::open_ambient_dir(path, ::cap_std::ambient_authority()).unwrap()
}

fn create_new_opts(mode: u32) -> CreateNew {
    #[cfg(windows)]
    {
        CreateNew {
            mode,
            access_mode: None,
        }
    }
    #[cfg(not(windows))]
    {
        CreateNew { mode }
    }
}

fn names(entries: &[RawDirEntry]) -> BTreeSet<(String, bool, bool)> {
    entries
        .iter()
        .map(|e| {
            (
                e.file_name.to_string_lossy().into_owned(),
                e.is_dir,
                e.is_file,
            )
        })
        .collect()
}

// ── 等价性 ──

/// P0：[open_read] 单层/多层文件与 `"."` 在两后端一致
/// 条件：root 内有 a.txt、sub/b.txt
/// 断言：两后端都能读到相同内容；`"."` 都能打开；缺失文件都是 NotFound
#[test]
fn open_read_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("a.txt"), "alpha").unwrap();
    stdfs::create_dir(tmp.path().join("sub")).unwrap();
    stdfs::write(tmp.path().join("sub/b.txt"), "beta").unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        let read = |rel: &Path| -> String {
            use std::io::Read as _;
            let mut file = (backend.open_read)(&dir, rel)
                .unwrap_or_else(|e| panic!("{} open_read {rel:?}: {e}", backend.name));
            let mut out = String::new();
            file.read_to_string(&mut out).unwrap();
            out
        };
        assert_eq!(read(Path::new("a.txt")), "alpha", "{}", backend.name);
        assert_eq!(read(Path::new("sub/b.txt")), "beta", "{}", backend.name);

        assert!((backend.open_read)(&dir, Path::new(".")).is_ok());

        let err = (backend.open_read)(&dir, Path::new("missing.txt")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{}", backend.name);
    }
}

/// P0：[create_new] 新建、已存在与 mode 在两后端一致
/// 条件：ok.txt 不存在，exists.txt 已存在
/// 断言：新建成功且内容可读、mode 为 0o600；重复创建报 AlreadyExists
#[cfg(unix)]
#[test]
fn create_new_matches_across_backends() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("exists.txt"), "x").unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        let ok_name = format!("ok-{}.txt", backend.name);
        let mut file = (backend.create_new)(&dir, Path::new(&ok_name), &create_new_opts(0o600))
            .unwrap_or_else(|e| panic!("{} create_new: {e}", backend.name));
        file.write_all(b"hello").unwrap();
        drop(file);

        assert_eq!(
            stdfs::read_to_string(tmp.path().join(&ok_name)).unwrap(),
            "hello",
            "{}",
            backend.name
        );
        let mode = stdfs::metadata(tmp.path().join(&ok_name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{}", backend.name);

        let err = (backend.create_new)(&dir, Path::new("exists.txt"), &create_new_opts(0o600))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{}", backend.name);
    }
}

/// P0：[read_dir] 条目集合（名称 / 类型）与点目录过滤在两后端一致
/// 条件：目录内有 2 个文件、1 个子目录
/// 断言：两后端集合相等，且都不含 `.` / `..`
#[test]
fn read_dir_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("a.txt"), "a").unwrap();
    stdfs::write(tmp.path().join("b.txt"), "b").unwrap();
    stdfs::create_dir(tmp.path().join("sub")).unwrap();
    let dir = pin(tmp.path());

    let mut per_backend = Vec::new();
    for backend in backends() {
        let entries = (backend.read_dir)(&dir, Path::new("."))
            .unwrap_or_else(|e| panic!("{} read_dir: {e}", backend.name));
        let set = names(&entries);
        assert!(
            !set.iter().any(|(n, ..)| n == "." || n == ".."),
            "{}",
            backend.name
        );
        assert_eq!(set.len(), 3, "{}", backend.name);
        per_backend.push(set);
    }
    assert_eq!(per_backend[0], per_backend[1]);
}

/// P0：[metadata] 普通文件 / 硬链接 / 目录 / 缺失在两后端一致
/// 条件：single.txt（nlink 1）、f.txt + 硬链接 link.txt（nlink 2）、目录 subdir
/// 断言：nlink 1 / 2、is_file 与缺失 NotFound 均一致
#[cfg(unix)]
#[test]
fn metadata_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("single.txt"), "x").unwrap();
    stdfs::write(tmp.path().join("f.txt"), "x").unwrap();
    stdfs::hard_link(tmp.path().join("f.txt"), tmp.path().join("link.txt")).unwrap();
    stdfs::create_dir(tmp.path().join("subdir")).unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        let single = (backend.metadata)(&dir, Path::new("single.txt")).unwrap();
        assert!(single.is_file, "{}", backend.name);
        assert_eq!(single.nlink, 1, "{}", backend.name);

        let file = (backend.metadata)(&dir, Path::new("f.txt")).unwrap();
        assert_eq!(file.nlink, 2, "{}", backend.name);

        let link = (backend.metadata)(&dir, Path::new("link.txt")).unwrap();
        assert_eq!(link.nlink, 2, "{}", backend.name);

        let subdir = (backend.metadata)(&dir, Path::new("subdir")).unwrap();
        assert!(!subdir.is_file, "{}", backend.name);

        let err = (backend.metadata)(&dir, Path::new("missing")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{}", backend.name);
    }
}

/// P1：[create_dir_all] 全新多级、部分已存在、同名文件在两后端一致
/// 条件：a/b/c 全新建；已存在 partial/x 再建 partial/y/z；blocker 是普通文件
/// 断言：多级创建成功；部分已存在不报错；文件挡路时两后端都失败
#[test]
fn create_dir_all_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        (backend.create_dir_all)(&dir, Path::new("a/b/c"), 0o700)
            .unwrap_or_else(|e| panic!("{} create_dir_all: {e}", backend.name));
        assert!(tmp.path().join("a/b/c").is_dir(), "{}", backend.name);

        stdfs::create_dir_all(tmp.path().join("partial")).unwrap();
        (backend.create_dir_all)(&dir, Path::new("partial/y/z"), 0o700)
            .unwrap_or_else(|e| panic!("{} create_dir_all partial: {e}", backend.name));
        assert!(tmp.path().join("partial/y/z").is_dir(), "{}", backend.name);

        stdfs::write(tmp.path().join("blocker"), "file").unwrap();
        assert!(
            (backend.create_dir_all)(&dir, Path::new("blocker/sub"), 0o700).is_err(),
            "{} must fail on a file component",
            backend.name
        );
    }
}

/// P1：[remove_file] 存在 / 不存在在两后端一致
/// 条件：gone.txt 存在
/// 断言：删除成功且文件消失；再次删除报 NotFound
#[test]
fn remove_file_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        stdfs::write(tmp.path().join("gone.txt"), "x").unwrap();
        (backend.remove_file)(&dir, Path::new("gone.txt"))
            .unwrap_or_else(|e| panic!("{} remove_file: {e}", backend.name));
        assert!(!tmp.path().join("gone.txt").exists(), "{}", backend.name);

        let err = (backend.remove_file)(&dir, Path::new("gone.txt")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{}", backend.name);
    }
}

/// P1：[rename] 同目录 / 跨子目录 / 覆盖目标在两后端一致
/// 条件：同目录 a→b；子目录 sub/c→sub/d；target 已存在
/// 断言：改名成功、内容保留、覆盖语义一致
#[test]
fn rename_matches_across_backends() {
    let tmp = TempDir::new().unwrap();
    let dir = pin(tmp.path());

    for backend in backends() {
        stdfs::write(tmp.path().join("a.txt"), "a").unwrap();
        (backend.rename)(&dir, Path::new("a.txt"), &dir, Path::new("b.txt"))
            .unwrap_or_else(|e| panic!("{} rename same dir: {e}", backend.name));
        assert_eq!(
            stdfs::read_to_string(tmp.path().join("b.txt")).unwrap(),
            "a"
        );

        stdfs::create_dir_all(tmp.path().join("sub")).unwrap();
        stdfs::write(tmp.path().join("sub/c.txt"), "c").unwrap();
        (backend.rename)(&dir, Path::new("sub/c.txt"), &dir, Path::new("sub/d.txt"))
            .unwrap_or_else(|e| panic!("{} rename across dir: {e}", backend.name));
        assert!(tmp.path().join("sub/d.txt").is_file(), "{}", backend.name);

        stdfs::write(tmp.path().join("target.txt"), "old").unwrap();
        (backend.rename)(&dir, Path::new("b.txt"), &dir, Path::new("target.txt"))
            .unwrap_or_else(|e| panic!("{} rename overwrite: {e}", backend.name));
        assert_eq!(
            stdfs::read_to_string(tmp.path().join("target.txt")).unwrap(),
            "a"
        );
    }
}

// ── 对抗性（ohos 后端 fail-closed） ──

/// P0：[ohos] 中间组件是符号链接时拒绝（无论指向根内还是根外）
/// 条件：root/link_in → real（相对）；root/link_out → ../escape（相对逃逸）
/// 断言：open_read / create_new / read_dir / metadata / remove_file / rename 均失败
#[cfg(unix)]
#[test]
fn ohos_rejects_symlinked_intermediate_component() {
    let tmp = TempDir::new().unwrap();
    stdfs::create_dir(tmp.path().join("real")).unwrap();
    stdfs::write(tmp.path().join("real/keep.txt"), "x").unwrap();
    std::os::unix::fs::symlink("real", tmp.path().join("link_in")).unwrap();
    std::os::unix::fs::symlink("../escape", tmp.path().join("link_out")).unwrap();
    let dir = pin(tmp.path());

    for link in ["link_in", "link_out"] {
        let target = format!("{link}/keep.txt");
        let rel = Path::new(&target);
        assert!((ohos_backend::open_read)(&dir, rel).is_err(), "{link}");
        assert!(
            (ohos_backend::create_new)(&dir, rel, &create_new_opts(0o600)).is_err(),
            "{link}"
        );
        assert!(
            (ohos_backend::read_dir)(&dir, Path::new(link)).is_err(),
            "{link}"
        );
        assert!((ohos_backend::metadata)(&dir, rel).is_err(), "{link}");
        assert!((ohos_backend::remove_file)(&dir, rel).is_err(), "{link}");
        assert!(
            (ohos_backend::rename)(&dir, rel, &dir, Path::new("moved.txt")).is_err(),
            "{link}"
        );
    }

    // 对照：cap-std 允许根内符号链接（记录两后端差异，不要求等价）。
    assert!((cap_backend::open_read)(&dir, Path::new("link_in/keep.txt")).is_ok());
}

/// P0：[ohos] 最后一段是符号链接时拒绝
/// 条件：root/file_link → real.txt（相对）
/// 断言：open_read / create_new / metadata / remove_file / rename 均失败
#[cfg(unix)]
#[test]
fn ohos_rejects_symlinked_final_component() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("real.txt"), "x").unwrap();
    std::os::unix::fs::symlink("real.txt", tmp.path().join("file_link")).unwrap();
    let dir = pin(tmp.path());
    let rel = Path::new("file_link");

    assert!((ohos_backend::open_read)(&dir, rel).is_err());
    assert!((ohos_backend::create_new)(&dir, rel, &create_new_opts(0o600)).is_err());
    assert!((ohos_backend::metadata)(&dir, rel).is_err());
    assert!((ohos_backend::remove_file)(&dir, rel).is_err());
    assert!((ohos_backend::rename)(&dir, rel, &dir, Path::new("moved.txt")).is_err());

    // 对照：cap-std 跟随链接。
    assert!((cap_backend::open_read)(&dir, rel).is_ok());
}

/// P0：[ohos] `..` 与绝对路径被拒绝
/// 条件：rel = "a/../b"、"/etc/passwd"
/// 断言：所有原语返回 InvalidInput
#[test]
fn ohos_rejects_parent_dir_and_absolute_paths() {
    let tmp = TempDir::new().unwrap();
    let dir = pin(tmp.path());

    for rel in [Path::new("a/../b"), Path::new("/etc/passwd")] {
        for err in [
            (ohos_backend::open_read)(&dir, rel).unwrap_err(),
            (ohos_backend::create_new)(&dir, rel, &create_new_opts(0o600)).unwrap_err(),
            (ohos_backend::read_dir)(&dir, rel).unwrap_err(),
            (ohos_backend::metadata)(&dir, rel).unwrap_err(),
            (ohos_backend::create_dir_all)(&dir, rel, 0o700).unwrap_err(),
            (ohos_backend::remove_file)(&dir, rel).unwrap_err(),
            (ohos_backend::rename)(&dir, rel, &dir, Path::new("x")).unwrap_err(),
        ] {
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "rel = {rel:?}");
        }
    }
}

/// P1：[ohos] 并发 `create_new` 同一路径只有一个成功
/// 条件：8 个线程同时对同一 rel 调 create_new
/// 断言：恰好 1 个 Ok，其余 AlreadyExists
#[test]
fn ohos_create_new_is_exclusive_under_concurrency() {
    use std::sync::{Arc, Barrier};

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let barrier = Arc::new(Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let root = root.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let dir = pin(&root);
                barrier.wait();
                (ohos_backend::create_new)(&dir, Path::new("race.txt"), &create_new_opts(0o600))
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .filter(|r| r.is_err())
            .all(|r| r.as_ref().unwrap_err().kind() == io::ErrorKind::AlreadyExists)
    );
}

/// P1：[ohos] `create_dir_all` 在已存在文件组件上失败且不产生后代目录
/// 条件：blocker 是文件，rel = "blocker/x/y"
/// 断言：返回错误，blocker 仍是文件，x 未被创建
#[test]
fn ohos_create_dir_all_stops_on_file_component() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("blocker"), "file").unwrap();
    let dir = pin(tmp.path());

    assert!((ohos_backend::create_dir_all)(&dir, Path::new("blocker/x/y"), 0o700).is_err());
    assert!(!tmp.path().join("blocker/x").exists());
}

/// P0：[ohos] `rename` 目的地是符号链接时拒绝
/// 条件：dst_link → target.txt（相对），源文件 src.txt 存在
/// 断言：ohos 返回错误且 src.txt 仍在；cap-std 的 rename 不跟随目的地链接，
///       会替换链接本身（记录两后端差异）
#[cfg(unix)]
#[test]
fn ohos_rejects_symlinked_rename_destination() {
    let tmp = TempDir::new().unwrap();
    stdfs::write(tmp.path().join("src.txt"), "src").unwrap();
    stdfs::write(tmp.path().join("target.txt"), "target").unwrap();
    std::os::unix::fs::symlink("target.txt", tmp.path().join("dst_link")).unwrap();
    let dir = pin(tmp.path());

    assert!(
        (ohos_backend::rename)(&dir, Path::new("src.txt"), &dir, Path::new("dst_link")).is_err()
    );
    assert!(tmp.path().join("src.txt").is_file());

    assert!((cap_backend::rename)(&dir, Path::new("src.txt"), &dir, Path::new("dst_link")).is_ok());
}

/// P0：[ohos] `create_dir_all` 中间组件是符号链接时拒绝
/// 条件：link → real（相对），rel = "link/sub"
/// 断言：ohos 返回错误且未在 real 下创建 sub；cap-std 跟随根内链接并成功
#[cfg(unix)]
#[test]
fn ohos_rejects_symlinked_create_dir_all_component() {
    let tmp = TempDir::new().unwrap();
    stdfs::create_dir(tmp.path().join("real")).unwrap();
    std::os::unix::fs::symlink("real", tmp.path().join("link")).unwrap();
    let dir = pin(tmp.path());

    assert!((ohos_backend::create_dir_all)(&dir, Path::new("link/sub"), 0o700).is_err());
    assert!(!tmp.path().join("real/sub").exists());

    assert!((cap_backend::create_dir_all)(&dir, Path::new("link/sub"), 0o700).is_ok());
}
