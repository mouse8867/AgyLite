use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum AfterLaunch {
    /// Hide the window into the system tray (alpha.2: real tray icon).
    Minimise,
    /// Close AgyLite after a successful launch.
    Close,
    /// Keep the window open.
    Keep,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Config {
    pub agy_path: Option<String>,
    pub proxy_host: String,
    pub proxy_port: Option<u16>,
    pub kill_residual: bool,
    pub autostart: bool,
    pub after_launch: AfterLaunch,
    /// When idling in the system tray, watch Antigravity's install directory
    /// via a zero-CPU kernel handle and automatically relaunch with proxy if
    /// an in-app OTA upgrade replaces the version file.
    #[serde(default = "default_true")]
    pub auto_relaunch_on_upgrade: bool,
    /// Base64 SHA-512 of the last pending update installer installed by AgyLite,
    /// used to prevent false-positive upgrade prompts when electron-updater
    /// leaves the installer cached in `pending/`.
    #[serde(default)]
    pub last_installed_update_sha512: Option<String>,
    /// PID and start_time (UNIX seconds from `sysinfo`) of the last Antigravity
    /// main process launched by AgyLite, used to distinguish a healthy proxied
    /// session from residual or unproxied external processes.
    #[serde(default)]
    pub last_launched_pid: Option<u32>,
    #[serde(default)]
    pub last_launched_start_time: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agy_path: None,
            proxy_host: "127.0.0.1".to_string(),
            proxy_port: None,
            kill_residual: true,
            autostart: false,
            after_launch: AfterLaunch::Minimise,
            auto_relaunch_on_upgrade: true,
            last_installed_update_sha512: None,
            last_launched_pid: None,
            last_launched_start_time: None,
        }
    }
}

/// Portable layout: config.json lives next to the executable.
pub fn config_path() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("config.json")
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Config>(&text) {
                return cfg;
            }
        }
        Config::default()
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(config_path(), text);
        }
    }
}
