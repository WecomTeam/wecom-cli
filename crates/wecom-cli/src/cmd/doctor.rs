//! `doctor` 扩展命令：检测当前环境是否满足 wecom-cli 的正常运行。
//!
//! 只做本地能力探测与一次 HTTPS 连通性检查，默认不触碰远端业务数据；
//! 产出固定 schema 的 JSON 报告，便于跨轮次比对。
//!
//! 覆盖组：
//! - `env`    运行环境（目标三元组、/proc、临时目录可写性）
//! - `fs`     配置目录往返、临时目录/cwd 大文件读写、沙箱内写/删、越界拒绝
//! - `crypto` AES-256-GCM 往返、keyring 可用性、凭据文件存在性
//! - `net`    DNS 解析、TLS 握手
//! - `output` JSON 序列化、非 TTY 信息
//! - `edge`   并发写、Unicode 文件名
//!
//! 退出码：0 全部 PASS/SKIP；1 存在 FAIL；clap 参数错误沿用框架退出码。

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Instant;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit};
use clap::{CommandFactory, FromArgMatches, Parser};
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use wecom_fs::{Fs, FsAccess};

use crate::config;

/// 单组启停：`--phase all` 或逗号分隔的组名。
const ALL_GROUPS: [&str; 6] = ["env", "fs", "crypto", "net", "output", "edge"];

#[derive(Debug, Parser)]
#[command(
    name = "doctor",
    about = "环境自检：检测当前环境是否满足 wecom-cli 正常运行（环境 / 文件系统 / 凭据 / 网络 / 输出 / 边界）"
)]
struct DoctorArgs {
    /// 报告输出路径（默认 ./doctor.json）
    #[arg(long, value_name = "PATH")]
    out: Option<PathBuf>,

    /// 只跑指定组，逗号分隔：env,fs,crypto,net,output,edge，或 all
    #[arg(long, default_value = "all", value_name = "GROUPS")]
    phase: String,

    /// 大文件读写校验的大小（MB）
    #[arg(long, default_value_t = 10, value_name = "MB")]
    max_mb: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum Status {
    Pass,
    Fail,
    Skip,
}

#[derive(Debug, Serialize)]
struct CheckResult {
    id: &'static str,
    group: &'static str,
    status: Status,
    duration_ms: u128,
    detail: String,
}

#[derive(Debug, Default, Serialize)]
struct Summary {
    pass: usize,
    fail: usize,
    skip: usize,
}

#[derive(Debug, Serialize)]
struct Report {
    schema: u32,
    cli_version: &'static str,
    commit: &'static str,
    target_platform: &'static str,
    distribution: &'static str,
    started_at: String,
    duration_ms: u128,
    checks: Vec<CheckResult>,
    summary: Summary,
}

/// 单项检查结果：通过附说明，或标记为客观跳过。
enum Outcome {
    Pass(String),
    Skip(String),
}

type CheckOutcome = std::result::Result<Outcome, String>;
type Result<T> = std::result::Result<T, wecom::Error>;

/// 将 `doctor` 注册为 wecom 扩展命令（与 `auth` 同等待遇，不触网）。
pub fn custom_command() -> wecom::CustomCommand {
    wecom::CustomCommand::new(DoctorArgs::command(), |run, matches| {
        Box::pin(async move {
            let args = DoctorArgs::from_arg_matches(matches).map_err(crate::Error::from)?;
            handle(run, args).await.map_err(wecom::Error::from)
        })
    })
}

/// 自检刻意绕过沙箱直接探测平台文件系统能力，`std::fs` 用法需显式豁免。
#[allow(clippy::disallowed_methods)]
async fn handle(run: &wecom::CliRun<'_>, args: DoctorArgs) -> crate::Result<()> {
    let started = Instant::now();
    let enabled = resolve_groups(&args.phase)?;
    let mut checks: Vec<CheckResult> = Vec::new();

    if enabled.contains(&"env") {
        check_env(&mut checks).await;
    }
    if enabled.contains(&"fs") {
        check_fs(run, &mut checks, args.max_mb).await;
    }
    if enabled.contains(&"crypto") {
        check_crypto(&mut checks);
    }
    if enabled.contains(&"net") {
        check_net(&mut checks).await;
    }
    if enabled.contains(&"output") {
        check_output(&mut checks);
    }
    if enabled.contains(&"edge") {
        check_edge(run, &mut checks).await;
    }

    let mut summary = Summary::default();
    for c in &checks {
        match c.status {
            Status::Pass => summary.pass += 1,
            Status::Fail => summary.fail += 1,
            Status::Skip => summary.skip += 1,
        }
    }

    let report = Report {
        schema: 1,
        cli_version: wecom::CLI_INFO.version,
        commit: wecom::CLI_INFO.commit_id,
        target_platform: wecom::CLI_INFO.platform,
        distribution: wecom::CLI_INFO.distribution,
        started_at: OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_else(|_| "unknown".into()),
        duration_ms: started.elapsed().as_millis(),
        checks,
        summary,
    };

    let out_path = args.out.unwrap_or_else(|| PathBuf::from("doctor.json"));
    let json =
        serde_json::to_string_pretty(&report).map_err(|e| other(format!("报告序列化失败：{e}")))?;
    std::fs::write(&out_path, format!("{json}\n"))
        .map_err(|e| other(format!("写入报告 {} 失败：{e}", out_path.display())))?;

    println!(
        "doctor: {} PASS / {} FAIL / {} SKIP  (report: {})",
        report.summary.pass,
        report.summary.fail,
        report.summary.skip,
        out_path.display()
    );
    for c in report.checks.iter().filter(|c| c.status == Status::Fail) {
        println!("  FAIL {} [{}] {}", c.id, c.group, c.detail);
    }

    if report.summary.fail > 0 {
        // 自检命令的失败需要体现到退出码，便于 CI / 设备侧脚本判断。
        std::process::exit(1);
    }
    Ok(())
}

fn resolve_groups(phase: &str) -> crate::Result<Vec<&'static str>> {
    let wanted: Vec<&str> = phase.split(',').map(str::trim).collect();
    if wanted.contains(&"all") {
        return Ok(ALL_GROUPS.to_vec());
    }
    for name in &wanted {
        if !ALL_GROUPS.contains(name) {
            return Err(other(format!(
                "未知的 phase：{name}（可选：all, {}）",
                ALL_GROUPS.join(", ")
            )));
        }
    }
    // 统一按 ALL_GROUPS 顺序返回，保证报告里检查项顺序稳定。
    Ok(ALL_GROUPS
        .iter()
        .copied()
        .filter(|g| wanted.contains(g))
        .collect())
}

fn record(
    checks: &mut Vec<CheckResult>,
    id: &'static str,
    group: &'static str,
    started: Instant,
    outcome: CheckOutcome,
) {
    let (status, detail) = match outcome {
        Ok(Outcome::Pass(d)) => (Status::Pass, d),
        Ok(Outcome::Skip(d)) => (Status::Skip, d),
        Err(e) => (Status::Fail, e),
    };
    checks.push(CheckResult {
        id,
        group,
        status,
        duration_ms: started.elapsed().as_millis(),
        detail,
    });
}

// ── env ───────────────────────────────────────────────────────

/// 自检刻意绕过沙箱直接探测平台文件系统能力，`std::fs` 用法需显式豁免。
#[allow(clippy::disallowed_methods)]
async fn check_env(checks: &mut Vec<CheckResult>) {
    let t = Instant::now();
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let detail = format!(
        "os={os} arch={arch} ohos_target={} home={}",
        cfg!(target_env = "ohos"),
        std::env::var("HOME").unwrap_or_else(|_| "<unset>".into())
    );
    record(checks, "env.platform", "env", t, Ok(Outcome::Pass(detail)));

    let t = Instant::now();
    let outcome = match std::fs::read_to_string("/proc/self/stat") {
        Ok(stat) => Ok(Outcome::Pass(format!(
            "readable, {} bytes",
            stat.len().min(4096)
        ))),
        Err(e) => Ok(Outcome::Skip(format!("/proc 不可读：{e}"))),
    };
    record(checks, "env.proc", "env", t, outcome);

    let t = Instant::now();
    let probe = Path::new("/tmp").join(format!(".wecom-doctor-{}", std::process::id()));
    let outcome = match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Ok(Outcome::Pass("/tmp 可写".into()))
        }
        Err(e) => Ok(Outcome::Skip(format!(
            "/tmp 不可写（{e}），使用固定临时目录回退"
        ))),
    };
    record(checks, "env.tmp_writable", "env", t, outcome);
}

// ── fs ────────────────────────────────────────────────────────

/// 自检刻意绕过沙箱直接探测平台文件系统能力，`std::fs` 用法需显式豁免。
#[allow(clippy::disallowed_methods)]
async fn check_fs(run: &wecom::CliRun<'_>, checks: &mut Vec<CheckResult>, max_mb: u32) {
    // 1. 配置目录往返（凭据/配置都在这里）
    let t = Instant::now();
    let probe = config::default_home_dir().join(".doctor-probe");
    let outcome = (|| -> CheckOutcome {
        std::fs::create_dir_all(probe.parent().unwrap_or(Path::new(".")))
            .map_err(|e| format!("创建配置目录失败：{e}"))?;
        std::fs::write(&probe, b"wecom-doctor").map_err(|e| format!("写入失败：{e}"))?;
        let read = std::fs::read(&probe).map_err(|e| format!("读回失败：{e}"))?;
        let _ = std::fs::remove_file(&probe);
        if read != b"wecom-doctor" {
            return Err("读回内容不一致".into());
        }
        Ok(Outcome::Pass(format!("{} 往返一致", probe.display())))
    })();
    record(checks, "fs.config_roundtrip", "fs", t, outcome);

    // 2. 固定临时目录大文件读写 + 校验和；平台无固定临时目录（OHOS）时
    //    该检查记为 SKIP，并改用 cwd 做同样的往返校验（fs.cwd_roundtrip）。
    let t = Instant::now();
    let mb = max_mb.max(1) as usize;
    let pinned_temp = config::pinned_temp_dir();
    let outcome = match &pinned_temp {
        Some(dir) => match std::fs::create_dir_all(dir) {
            Ok(()) => large_file_roundtrip(dir, mb),
            Err(e) => Err(format!("创建 {} 失败：{e}", dir.display())),
        },
        None => Ok(Outcome::Skip(
            "平台无固定临时目录（workspace roots 只含 cwd）".into(),
        )),
    };
    record(checks, "fs.temp_roundtrip", "fs", t, outcome);

    if pinned_temp.is_none() {
        let t = Instant::now();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        record(
            checks,
            "fs.cwd_roundtrip",
            "fs",
            t,
            large_file_roundtrip(&cwd, mb),
        );
    }

    // 3. 沙箱内写入 / 读回 / 删除
    let t = Instant::now();
    let fs = run.get_fs();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let rel = cwd.join(format!("doctor-{}.txt", std::process::id()));
    let outcome = match async {
        fs.atomic_write(&rel, b"sandbox", Some(0o600)).await?;
        let text = fs.read_to_string(&rel).await?;
        fs.remove_file(&rel).await?;
        Ok::<String, wecom::Error>(text)
    }
    .await
    {
        Ok(text) if text == "sandbox" => Ok(Outcome::Pass(format!(
            "沙箱写读删成功（{}）",
            rel.display()
        ))),
        Ok(text) => Err(format!("沙箱读回内容不一致：{text:?}")),
        Err(e) => Err(format!("沙箱写读删失败：{e}")),
    };
    record(checks, "fs.sandbox_write", "fs", t, outcome);

    // 4. 越界路径必须被拒
    let t = Instant::now();
    let escape = cwd
        .parent()
        .unwrap_or(Path::new("/"))
        .join("wecom-doctor-escape");
    let outcome = match fs.resolve(&escape, FsAccess::Write).await {
        Ok(p) => Err(format!("越界路径未被拒绝：{}", p.display())),
        Err(_) => Ok(Outcome::Pass("越界路径被拒绝".into())),
    };
    record(checks, "fs.sandbox_escape_denied", "fs", t, outcome);
}

/// 在 `dir` 写入 `mb` MB 随机数据、读回并比对 SHA-256。
#[allow(clippy::disallowed_methods)]
fn large_file_roundtrip(dir: &Path, mb: usize) -> CheckOutcome {
    let path = dir.join(format!("doctor-{}.bin", std::process::id()));
    let mut data = vec![0u8; mb * 1024 * 1024];
    rand::rng().fill_bytes(&mut data);
    let digest = Sha256::digest(&data);
    std::fs::write(&path, &data).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    let read = std::fs::read(&path).map_err(|e| format!("读回失败：{e}"))?;
    let _ = std::fs::remove_file(&path);
    if Sha256::digest(&read) != digest {
        return Err("读回校验和不一致".into());
    }
    Ok(Outcome::Pass(format!(
        "{} MB 往返一致（{}）",
        mb,
        dir.display()
    )))
}

// ── crypto ────────────────────────────────────────────────────

/// 自检刻意绕过沙箱直接探测平台文件系统能力，`std::fs` 用法需显式豁免。
#[allow(clippy::disallowed_methods)]
fn check_crypto(checks: &mut Vec<CheckResult>) {
    let t = Instant::now();
    let outcome = (|| -> CheckOutcome {
        let mut key = [0u8; 32];
        rand::rng().fill_bytes(&mut key);
        let mut nonce_bytes = [0u8; 12];
        rand::rng().fill_bytes(&mut nonce_bytes);

        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化失败：{e}"))?;
        let nonce = aes_gcm::Nonce::from(nonce_bytes);
        let plaintext = b"wecom-cli doctor payload";
        let sealed = cipher
            .encrypt(&nonce, plaintext.as_slice())
            .map_err(|e| format!("加密失败：{e}"))?;
        let opened = cipher
            .decrypt(&nonce, sealed.as_slice())
            .map_err(|e| format!("解密失败：{e}"))?;
        if opened != plaintext {
            return Err("解密结果与原文不一致".into());
        }
        Ok(Outcome::Pass(format!(
            "AES-256-GCM 往返一致（{} B）",
            opened.len()
        )))
    })();
    record(checks, "crypto.roundtrip", "crypto", t, outcome);

    let t = Instant::now();
    let outcome = match crate::auth::crypto::probe_keyring() {
        crate::auth::crypto::KeyringProbe::Available(detail) => Ok(Outcome::Pass(detail)),
        crate::auth::crypto::KeyringProbe::Unavailable(detail) => Ok(Outcome::Skip(detail)),
        crate::auth::crypto::KeyringProbe::Failed(detail) => Err(detail),
    };
    record(checks, "crypto.keyring", "crypto", t, outcome);

    let t = Instant::now();
    let cred = config::default_home_dir().join("credentials.enc");
    let outcome = match std::fs::metadata(&cred) {
        Ok(meta) => Ok(Outcome::Pass(format!("凭据文件存在（{} B）", meta.len()))),
        Err(_) => Ok(Outcome::Skip("未授权，无 credentials.enc".into())),
    };
    record(checks, "crypto.credentials", "crypto", t, outcome);
}

// ── net ───────────────────────────────────────────────────────

async fn check_net(checks: &mut Vec<CheckResult>) {
    const HOST: &str = "qyapi.weixin.qq.com";

    let t = Instant::now();
    let outcome = match tokio::net::lookup_host((HOST, 443)).await {
        Ok(mut addrs) => match addrs.next() {
            Some(addr) => Ok(Outcome::Pass(format!("{HOST} -> {addr}"))),
            None => Err("DNS 无结果".into()),
        },
        Err(e) => Err(format!("DNS 解析失败：{e}")),
    };
    record(checks, "net.dns", "net", t, outcome);

    let t = Instant::now();
    let outcome = async {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| format!("构造 HTTP 客户端失败：{e}"))?;
        let resp = client
            .get(format!("https://{HOST}/"))
            .send()
            .await
            .map_err(|e| format!("请求失败：{e}"))?;
        let status = resp.status();
        if status.as_u16() >= 500 {
            return Err(format!("服务端返回 {status}"));
        }
        Ok(Outcome::Pass(format!("TLS 握手成功，HTTP {status}")))
    }
    .await;
    record(checks, "net.tls", "net", t, outcome);
}

// ── output ────────────────────────────────────────────────────

fn check_output(checks: &mut Vec<CheckResult>) {
    let t = Instant::now();
    let outcome = match serde_json::to_string(&serde_json::json!({"ok": true})) {
        Ok(s) if s.contains("true") => Ok(Outcome::Pass(s)),
        Ok(s) => Err(format!("JSON 内容异常：{s}")),
        Err(e) => Err(format!("JSON 序列化失败：{e}")),
    };
    record(checks, "output.json", "output", t, outcome);

    let t = Instant::now();
    let detail = format!(
        "stdout_tty={} stdout_is_terminal={}",
        std::io::stdout().is_terminal(),
        std::io::stderr().is_terminal()
    );
    record(checks, "output.tty", "output", t, Ok(Outcome::Pass(detail)));
}

// ── edge ──────────────────────────────────────────────────────

/// 自检刻意绕过沙箱直接探测平台文件系统能力，`std::fs` 用法需显式豁免。
#[allow(clippy::disallowed_methods)]
async fn check_edge(run: &wecom::CliRun<'_>, checks: &mut Vec<CheckResult>) {
    let t = Instant::now();
    let fs = run.get_fs().clone();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let base = std::process::id();
    let (r0, r1, r2, r3) = tokio::join!(
        write_probe(fs.clone(), cwd.clone(), base, 0),
        write_probe(fs.clone(), cwd.clone(), base, 1),
        write_probe(fs.clone(), cwd.clone(), base, 2),
        write_probe(fs.clone(), cwd.clone(), base, 3),
    );
    let outcome = match (r0, r1, r2, r3) {
        (Ok(()), Ok(()), Ok(()), Ok(())) => Ok(Outcome::Pass("4 路并发写删成功".into())),
        (e0, e1, e2, e3) => {
            let errs = [e0.err(), e1.err(), e2.err(), e3.err()];
            Err(format!(
                "并发写删失败：{}",
                errs.iter()
                    .filter_map(|e| e.as_ref().map(ToString::to_string))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ))
        }
    };
    record(checks, "edge.concurrent", "edge", t, outcome);

    let t = Instant::now();
    let path = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("自检-unicode-文件.txt");
    let outcome = (|| -> CheckOutcome {
        std::fs::write(&path, b"unicode").map_err(|e| format!("写入失败：{e}"))?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("读取失败：{e}"))?;
        let _ = std::fs::remove_file(&path);
        if text != "unicode" {
            return Err("读回内容不一致".into());
        }
        Ok(Outcome::Pass("Unicode 文件名可写可读".into()))
    })();
    record(checks, "edge.unicode_path", "edge", t, outcome);
}

/// 单路并发探针：写 → 删。
async fn write_probe(fs: std::sync::Arc<dyn Fs>, cwd: PathBuf, base: u32, idx: u32) -> Result<()> {
    let path = cwd.join(format!("doctor-conc-{base}-{idx}.txt"));
    fs.atomic_write(&path, format!("w{idx}").as_bytes(), None)
        .await?;
    fs.remove_file(&path).await?;
    Ok(())
}

fn other(msg: impl Into<String>) -> crate::Error {
    crate::Error::Other(Box::new(std::io::Error::other(msg.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P0：`--phase all` 展开为全部组
    #[test]
    fn phase_all_expands() {
        assert_eq!(resolve_groups("all").unwrap(), ALL_GROUPS.to_vec());
    }

    /// P0：逗号分隔只保留指定组，且保序
    #[test]
    fn phase_subset_keeps_order() {
        assert_eq!(resolve_groups("net, fs").unwrap(), vec!["fs", "net"]);
    }

    /// P1：未知组名报错，不静默忽略
    #[test]
    fn phase_unknown_is_error() {
        assert!(resolve_groups("env,unknown").is_err());
    }

    /// P1：空 phase 报错
    #[test]
    fn phase_empty_is_error() {
        assert!(resolve_groups("").is_err());
    }
}
