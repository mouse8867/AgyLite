//! Antigravity OTA update detection, one-click silent install + proxied relaunch,
//! and version tracking for the zero-CPU tray upgrade watcher.
//!
//! How Antigravity updates on Windows (verified on disk):
//! - Uses `electron-updater` + NSIS (`resources/app-update.yml`).
//! - When an OTA update is pushed, Antigravity downloads the complete installer
//!   into `%LOCALAPPDATA%\antigravity-updater\pending\` alongside
//!   `update-info.json` (`fileName`, `sha512`).
//! - Once installed by Antigravity itself, `electron-updater` copies the
//!   installer to `%LOCALAPPDATA%\antigravity-updater\installer.exe` and
//!   updates `<install_dir>\version`.
//!
//! We use BOTH `installer.exe` SHA-512 comparison and `config.json`'s
//! `last_installed_update_sha512` to guarantee zero false-positive prompts.

use crate::config::Config;
use crate::detect;
use crate::launch;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct PendingUpdate {
    pub installer_path: PathBuf,
    pub sha512: String,
    pub size_bytes: u64,
}

#[derive(Deserialize)]
struct UpdateInfo {
    #[serde(rename = "fileName")]
    file_name: String,
    sha512: String,
}

/// Parent directory of `Antigravity.exe`.
pub fn install_dir(cfg: &Config) -> Option<PathBuf> {
    let exe = cfg.agy_path.as_deref()?;
    Path::new(exe).parent().map(|p| p.to_path_buf())
}

/// Read `<install_dir>\version` (trimmed), e.g. `"44.9.1"`.
pub fn installed_version(cfg: &Config) -> Option<String> {
    let dir = install_dir(cfg)?;
    let text = std::fs::read_to_string(dir.join("version")).ok()?;
    let v = text.trim();
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// Read `updaterCacheDirName` from `<install_dir>\resources\app-update.yml`,
/// defaulting to `"antigravity-updater"`.
fn updater_cache_dir_name(cfg: &Config) -> String {
    if let Some(dir) = install_dir(cfg) {
        if let Ok(yml) = std::fs::read_to_string(dir.join("resources").join("app-update.yml")) {
            for line in yml.lines() {
                if let Some(rest) = line.trim().strip_prefix("updaterCacheDirName:") {
                    let name = rest.trim().trim_matches('"').trim_matches('\'');
                    if !name.is_empty() {
                        return name.to_string();
                    }
                }
            }
        }
    }
    "antigravity-updater".to_string()
}

/// `%LOCALAPPDATA%\<updaterCacheDirName>`.
fn updater_cache_dir(cfg: &Config) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join(updater_cache_dir_name(cfg)))
}

/// Compute base64-encoded SHA-512 of a file in 64 KB streaming chunks.
pub fn file_sha512_base64(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("无法读取安装包：{e}"))?;
    let mut hasher = Sha512::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取安装包失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(base64::engine::general_purpose::STANDARD.encode(digest))
}

/// Verify that `path`'s SHA-512 matches `expected_b64`.
pub fn verify_sha512(path: &Path, expected_b64: &str) -> Result<(), String> {
    let actual = file_sha512_base64(path)?;
    if actual == expected_b64.trim() {
        Ok(())
    } else {
        Err("安装包 SHA-512 校验不通过（可能尚未下载完成或文件损坏）".to_string())
    }
}

/// Detect whether Antigravity has downloaded an un-installed OTA update into
/// `%LOCALAPPDATA%\antigravity-updater\pending\`.
///
/// Returns `None` if no pending update exists or if it has already been
/// installed (either by AgyLite or by Antigravity itself).
pub fn detect_pending_update(cfg: &Config) -> Option<PendingUpdate> {
    let cache_dir = updater_cache_dir(cfg)?;
    let pending_dir = cache_dir.join("pending");
    let info_text = std::fs::read_to_string(pending_dir.join("update-info.json")).ok()?;
    let info: UpdateInfo = serde_json::from_str(&info_text).ok()?;
    if info.file_name.trim().is_empty() || info.sha512.trim().is_empty() {
        return None;
    }

    let installer_path = pending_dir.join(&info.file_name);
    let meta = std::fs::metadata(&installer_path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }

    // Anti-false-positive #1: AgyLite already installed this exact package.
    if cfg.last_installed_update_sha512.as_deref() == Some(info.sha512.trim()) {
        return None;
    }

    // Anti-false-positive #2: Antigravity itself already ran this exact
    // package (`electron-updater` copies it to `..\installer.exe`).
    let installed_copy = cache_dir.join("installer.exe");
    if let Ok(inst_meta) = std::fs::metadata(&installed_copy) {
        if inst_meta.len() == meta.len() {
            if let Ok(inst_sha) = file_sha512_base64(&installed_copy) {
                if inst_sha == info.sha512.trim() {
                    return None;
                }
            }
        }
    }

    Some(PendingUpdate {
        installer_path,
        sha512: info.sha512.trim().to_string(),
        size_bytes: meta.len(),
    })
}

/// Verify, silently install the pending NSIS package, and relaunch Antigravity
/// with AgyLite's process-level proxy injected.
pub fn install_and_relaunch(
    cfg: &mut Config,
    pending: &PendingUpdate,
) -> Result<String, String> {
    if !pending.installer_path.is_file() {
        return Err("待安装更新包已不存在，请重新检测".to_string());
    }
    if cfg.proxy_port.is_none() {
        return Err("尚未检测到可用代理端口，请先确保代理软件已运行".to_string());
    }

    // 1. Verify integrity before running the installer.
    verify_sha512(&pending.installer_path, &pending.sha512)?;

    // 2. Clean running Antigravity / language_server so file replacement succeeds.
    if launch::kill_residual() > 0 {
        std::thread::sleep(Duration::from_millis(800));
    }

    // 3. Run NSIS installer silently and wait for it to finish.
    let status = Command::new(&pending.installer_path)
        .arg("/S")
        .status()
        .map_err(|e| format!("启动官方安装程序失败：{e}"))?;
    if !status.success() {
        return Err(format!("官方安装程序异常退出（退出码 {:?}）", status.code()));
    }

    // 4. Give NSIS a moment in case it spawns an unproxied Antigravity window,
    //    then force-clean and relaunch with our proxy variables injected.
    std::thread::sleep(Duration::from_millis(1500));

    // Refresh agy_path if the upgrade moved or reinstalled it.
    if cfg
        .agy_path
        .as_deref()
        .map(|p| !Path::new(p).exists())
        .unwrap_or(true)
    {
        cfg.agy_path = detect::find_antigravity().map(|p| p.display().to_string());
    }

    let msg = launch::launch_force_clean(cfg)?;
    let ver = installed_version(cfg)
        .map(|v| format!("（v{v}）"))
        .unwrap_or_default();
    Ok(format!("已升级到最新版{ver}，并{msg}"))
}

/// Called in a short-lived background thread when the zero-CPU tray watcher
/// detects that Antigravity's `version` file changed (meaning an in-app OTA
/// upgrade just replaced the installation).
///
/// Waits briefly for the installer to finish launching the new unproxied
/// Antigravity process, then cleanly replaces it with a proxied launch.
pub fn relaunch_after_external_upgrade(mut cfg: Config) {
    // Wait up to 25s for the installer to spawn the new Antigravity process.
    let mut saw_running = false;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(500));
        if !detect::find_processes("antigravity").is_empty() {
            saw_running = true;
            break;
        }
    }
    if !saw_running {
        return;
    }

    // Let the newly-spawned process settle briefly so the installer has exited.
    std::thread::sleep(Duration::from_millis(2500));

    if cfg.proxy_port.is_none() {
        let ports = detect::scan_ports();
        if let Some(best) = detect::best_port(&ports) {
            cfg.proxy_port = Some(best.port);
        }
    }
    if cfg.proxy_port.is_some() {
        let _ = launch::launch_force_clean(&mut cfg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha512_base64_matches_known_vector() {
        let tmp = std::env::temp_dir().join("agylite_sha512_test.bin");
        std::fs::write(&tmp, b"abc").unwrap();
        // Known SHA-512("abc") in standard base64
        let expected = "3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw==";
        assert!(verify_sha512(&tmp, expected).is_ok());
        assert!(verify_sha512(&tmp, "wrong").is_err());
        let _ = std::fs::remove_file(&tmp);
    }
}
