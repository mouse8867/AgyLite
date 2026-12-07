//! Self-update check & online installer for AgyLite itself via GitHub Releases.
//!
//! Uses Windows' built-in `curl.exe` over the detected local proxy (falling back
//! to direct connection if no proxy port is configured) so it adds zero TLS/HTTP
//! crate overhead and works reliably in mainland China.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/mouse8867/AgyLite/releases/latest";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/mouse8867/AgyLite/releases";

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub body: String,
    pub html_url: String,
    pub exe_url: Option<String>,
    pub sha256_url: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn new_curl_cmd(proxy: Option<&str>) -> Command {
    let mut cmd = Command::new("curl");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(["-sSLf", "--connect-timeout", "8"]);
    if let Some(p) = proxy {
        cmd.args(["-x", p]);
    }
    cmd
}

/// Parse `(major, minor, patch, pre_label, pre_num)` from a version string like
/// `"v2.0.0-alpha.6"` or `"2.0.0"`.
fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<(String, u64)>)> {
    let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut nums = core.split('.');
    let major = nums.next()?.parse::<u64>().ok()?;
    let minor = nums.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = nums.next().unwrap_or("0").parse::<u64>().ok()?;

    let pre_parsed = pre.map(|p| {
        if let Some((lbl, n)) = p.rsplit_once('.') {
            if let Ok(num) = n.parse::<u64>() {
                return (lbl.to_lowercase(), num);
            }
        }
        (p.to_lowercase(), 0)
    });
    Some((major, minor, patch, pre_parsed))
}

/// Returns true when `latest` is strictly newer than `current`.
pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let (Some(l), Some(c)) = (parse_semver(latest), parse_semver(current)) else {
        return false;
    };
    match (l.0, l.1, l.2).cmp(&(c.0, c.1, c.2)) {
        std::cmp::Ordering::Greater => return true,
        std::cmp::Ordering::Less => return false,
        std::cmp::Ordering::Equal => {}
    }
    // Same major.minor.patch: stable (None) > pre-release (Some).
    match (l.3, c.3) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(lp), Some(cp)) => lp > cp,
    }
}

/// Query GitHub Releases for a newer AgyLite version.
/// Returns `Ok(Some(info))` if a newer version exists, `Ok(None)` if already
/// up-to-date.
pub fn check_latest_release(proxy: Option<&str>) -> Result<Option<ReleaseInfo>, String> {
    let mut cmd = new_curl_cmd(proxy);
    cmd.args([
        "--max-time",
        "15",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: AgyLite",
        GITHUB_LATEST_API,
    ]);
    let out = cmd
        .output()
        .map_err(|e| format!("无法调用 curl 检查更新：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("检查更新失败（退出码 {:?}）", out.status.code())
        } else {
            format!("检查更新失败：{err}")
        });
    }

    let rel: GhRelease =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("解析更新信息失败：{e}"))?;

    if !is_newer_version(&rel.tag_name, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }

    let mut exe_url = None;
    let mut sha256_url = None;
    for asset in rel.assets {
        let lower = asset.name.to_lowercase();
        if lower == "agylite.exe" {
            exe_url = Some(asset.browser_download_url);
        } else if lower == "agylite.exe.sha256" {
            sha256_url = Some(asset.browser_download_url);
        }
    }

    let html_url = if rel.html_url.is_empty() {
        GITHUB_RELEASES_URL.to_string()
    } else {
        rel.html_url
    };

    Ok(Some(ReleaseInfo {
        tag_name: rel.tag_name,
        body: rel.body,
        html_url,
        exe_url,
        sha256_url,
    }))
}

fn file_sha256_hex(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("读取更新文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取更新文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Download the new `AgyLite.exe`, verify SHA-256 (when `.sha256` asset exists),
/// and spawn a detached updater script that swaps the binary and relaunches.
pub fn download_and_apply_update(info: &ReleaseInfo, proxy: Option<&str>) -> Result<(), String> {
    let exe_url = info
        .exe_url
        .as_deref()
        .ok_or_else(|| "该版本未附带 AgyLite.exe，请打开发布页手动下载".to_string())?;
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法定位当前程序路径：{e}"))?;
    let dir = current_exe
        .parent()
        .ok_or_else(|| "无法获取当前程序目录".to_string())?;
    let new_exe = dir.join("AgyLite.exe.new");

    // 1. Download new binary.
    let mut dl = new_curl_cmd(proxy);
    dl.args([
        "--max-time",
        "120",
        "-H",
        "User-Agent: AgyLite",
        "-o",
        &new_exe.display().to_string(),
        exe_url,
    ]);
    let out = dl
        .output()
        .map_err(|e| format!("下载更新失败：{e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&new_exe);
        return Err(format!(
            "下载新版 AgyLite.exe 失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    // 2. Verify SHA-256 if the release provides AgyLite.exe.sha256.
    if let Some(sha_url) = info.sha256_url.as_deref() {
        let mut sha_cmd = new_curl_cmd(proxy);
        sha_cmd.args(["--max-time", "20", "-H", "User-Agent: AgyLite", sha_url]);
        let sha_out = sha_cmd
            .output()
            .map_err(|e| format!("下载校验文件失败：{e}"))?;
        if !sha_out.status.success() {
            let _ = std::fs::remove_file(&new_exe);
            return Err("下载 SHA-256 校验文件失败，已取消更新".to_string());
        }
        let expected_text = String::from_utf8_lossy(&sha_out.stdout);
        let expected_hex = expected_text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_lowercase();
        if expected_hex.len() != 64 {
            let _ = std::fs::remove_file(&new_exe);
            return Err("SHA-256 校验文件格式无效，已取消更新".to_string());
        }
        let actual_hex = file_sha256_hex(&new_exe)?;
        if actual_hex != expected_hex {
            let _ = std::fs::remove_file(&new_exe);
            return Err("SHA-256 校验不通过，文件可能已损坏，已取消更新".to_string());
        }
    }

    // 3. Spawn detached Windows script to replace current exe after exit and relaunch.
    #[cfg(windows)]
    {
        let pid = std::process::id();
        let cur = current_exe.display().to_string();
        let tmp = new_exe.display().to_string();
        let script = format!(
            "Start-Sleep -Milliseconds 700; \
             for($i=0;$i -lt 30;$i++){{ if(-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)){{break}}; Start-Sleep -Milliseconds 200 }}; \
             Move-Item -LiteralPath '{tmp}' -Destination '{cur}' -Force; \
             Start-Process -FilePath '{cur}'",
            pid = pid,
            tmp = tmp.replace('\'', "''"),
            cur = cur.replace('\'', "''"),
        );
        Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .spawn()
            .map_err(|e| format!("启动自更新替换脚本失败：{e}"))?;
    }

    Ok(())
}

/// Open a URL in the user's default browser without flashing a console window.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("rundll32");
        cmd.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.args(["url.dll,FileProtocolHandler", url]).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("v2.0.0-alpha.7", "2.0.0-alpha.6"));
        assert!(is_newer_version("v2.0.0", "2.0.0-alpha.6"));
        assert!(is_newer_version("v2.0.1", "2.0.0"));
        assert!(!is_newer_version("v2.0.0-alpha.6", "2.0.0-alpha.6"));
        assert!(!is_newer_version("v2.0.0-alpha.5", "2.0.0-alpha.6"));
        assert!(!is_newer_version("v2.0.0-alpha.9", "2.0.0"));
    }
}
