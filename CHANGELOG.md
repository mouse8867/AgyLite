# Changelog

本项目按 alpha 递增发布：每个 alpha 修掉一个用户实测报出的问题。
更早版本（alpha.1–alpha.3）的修复记录保存在各自源文件顶部的 BUG 注释里
（`src/tray.rs`、`src/main.rs`）。

## v2.0.5 — 2026-12-14

彻底修复部分 Windows + NVIDIA 驱动环境下**打开 AgyLite 立即纯白屏（无任何画面输出）**的问题：

- **切换渲染后端为原生 DirectX 12 / wgpu（`Cargo.toml`）**：将 `eframe` 后端从 `glow`（传统 WGL OpenGL，在部分 Windows / NVIDIA DWM 合成状态下会出现白屏）切换为 `wgpu`（Windows 下走原生 DirectX 12 / Vulkan），彻底绕开 OpenGL `nvoglv64.dll` 白屏故障。

## v2.0.4 — 2026-12-12

彻底修复**从托盘重新打开窗口或多次开关窗口后可能出现彻底白屏**的问题：

- **干净关闭窗口（`src/win.rs`）**：将 `WndProc` 钩子中的 `DestroyWindow` 改为投递标准 `WM_CLOSE`，让 `eframe` / `egui_glow` 在 `HWND` 销毁前完成 OpenGL 上下文与渲染器清理。
- **托盘恢复拉起全新进程（`src/main.rs`）**：点击托盘或「显示窗口」时不再在同一进程内二次重入 `eframe::run_native`（避免 `winit` 复用 `EventLoop` 与 NVIDIA OpenGL 驱动状态残留导致白屏），改为释放托盘图标后拉起全新 `AgyLite.exe` 实例，确保每次打开界面都是干净独立的 OpenGL 上下文。

## v2.0.3 — 2026-12-07

优化 **「设置 → 关于 AgyLite」** 页的更新体验：

- 在「关于 AgyLite」卡片内检测到新版本时，直接就地展示 **「立即在线更新并重启」**、**「查看更新内容」** 与 **「打开 Release 页面下载」** 按钮（之前仅在「状态」页展示），无需切回首页即可直接一键更新。

## v2.0.2 — 2026-12-07

修复**Antigravity 正在带代理正常运行时，新版 AgyLite 仍误报「发现未带代理/残留进程」**的问题：

- **直接读取进程真实代理环境变量（`src/win.rs` / `src/detect.rs`）**：
  - 通过 Win32 `NtQueryInformationProcess` + `ReadProcessMemory` 读取运行中 `Antigravity.exe` 进程 PEB 环境块里的 `HTTP_PROXY` / `HTTPS_PROXY`。
  - 即使 Antigravity 是在升级 AgyLite 之前启动的、或 `config.json` 中尚未记录 `last_launched_pid`，只要进程树中确实带有代理环境变量，即准确识别为 **「Antigravity 正在通过代理正常运行」**。

## v2.0.1 — 2026-12-07

彻底解决 **Antigravity 客户端 OTA 升级重启后丢失代理环境变量、无法连接模型** 的体验割裂问题，并补齐进程状态精准甄别与 AgyLite 自身版本更新能力：

### 改动

- **精准区分「正常运行中」与「残留/未带代理进程」（`src/config.rs` / `src/detect.rs` / `src/preflight.rs` / `src/main.rs`）**：
  - 启动 Antigravity 时记录主进程 PID 与启动时间，托盘唤醒重新自检时准确识别：
    - `RunningProxied`：显示 `✅ Antigravity 正在通过代理正常运行`，主按钮切换为柔和的「重启 Antigravity（清理并重新注入代理）」，不再误报「发现残留进程」。
    - `UnproxiedOrResidual`：仅在存在僵尸残留或非 AgyLite 拉起的无代理进程时才提示黄灯「发现未带代理/残留进程」并高亮提示清理启动。
- **AgyLite 自身版本检测与在线更新（`src/self_update.rs`）**：
  - 打开窗口自检完成后，自动通过已检测到的本地代理请求 GitHub Releases API（不占用托盘待机 CPU），发现新版时在状态页展示更新说明（Release Notes），支持 **「立即在线更新」**（下载新版 `AgyLite.exe` 并校验 `AgyLite.exe.sha256` 后自动替换重启）以及 **「打开 Release 页面下载」**；「设置 → 关于」页同步提供手动检查按钮。
- **新增 `src/updater.rs` & 动态升级按钮**：
  - 启动自检时自动检测 Antigravity 后台下载到 `%LOCALAPPDATA%\antigravity-updater\pending\` 的待安装更新包（结合 `installer.exe` SHA-512 比对 + `config.json` 已安装记录双重防误报）。
  - 仅在检测到未安装的新版更新包时，于主按钮下方动态显示 **「升级到最新版并启动（免 TUN）」** 按钮（无更新时完全不显示）；点击后自动执行 SHA-512 完整性校验 → 清理旧进程 → NSIS `/S` 静默升级 → 注入代理环境变量拉起新版 Antigravity。
- **托盘 0% CPU 内核级升级监听（`src/tray.rs`）**：
  - 托盘待机改用 `MsgWaitForMultipleObjects` 同时等待 Win32 托盘消息和 Antigravity 安装目录的内核变更通知句柄（`FindFirstChangeNotificationW`），待机依然保持 **0.00% CPU**。
  - 若用户在 Antigravity 客户端内直接点击「重启升级」，AgyLite 在安装目录 `version` 更新后自动等待新窗口拉起并无缝切换回带代理状态（可在「设置」中开关，默认开启）。
- **托盘右键菜单新增「重启 Antigravity（带代理）」**：无需打开主窗口即可一键清理无代理进程并用代理重启。

## v2.0.0-alpha.5 — 2026-12-01

彻底修复托盘常驻一段时间后**主线程吃满 1 个 CPU 逻辑核心**（8 核 16 线程 5800X 上持续占 6.x%）的故障。

### 根因

`eframe 0.31` 的 `check_redraw_requests()` 在任意重绘到期时会先把 winit 事件循环切到 `ControlFlow::Poll`（无休眠忙轮询），再请求 `WM_PAINT`，期待下一帧画完后切回 `ControlFlow::Wait`。但窗口用 `ViewportCommand::Visible(false)`（Win32 `SW_HIDE`）隐藏后永远不会再收到 `WM_PAINT`，导致事件循环**永久卡死在 `ControlFlow::Poll` 死循环中空转**（由旧代码里隐藏态的 `request_repaint_after(250ms)`、点击动画或失焦事件触发）。

### 改动

- `src/main.rs`：删除隐藏态的 `request_repaint_after(250ms)` 遗留代码；启用 `eframe` 的 `run_and_return: true`，收进托盘时真正关闭 eframe/OpenGL 窗口并释放显存/GL 上下文，待机时在主线程阻塞于 Win32 `GetMessageW`（**0.00% CPU**），点击托盘或「显示窗口」时再按需拉起窗口。
- `src/tray.rs`：移除 40ms 后台轮询线程，改用 `tray-icon` 原生事件回调（`TrayIconEvent::set_event_handler` / `MenuEvent::set_event_handler`）；托盘图标由主线程 `thread_local!` 跨窗口生命周期持有，并增加短暂重试以容忍开机自启时 `explorer.exe` 尚未就绪。
- `src/win.rs`：安装主窗口 `WndProc` 子类钩子，拦截标题栏最小化（`SC_MINIMIZE`）及托盘隐藏/退出消息，干净销毁窗口退出 eframe 循环，避免最小化后因无 `WM_PAINT` 卡住关窗。
- `scripts/verify_tray.ps1`：新增「托盘待机 3 秒 CPU 占用归零（单核 < 1%）」回归断言，防止同类问题复发。

## v2.0.0-alpha.4 — 2026-11-24

修掉用户报出的最后一个 bug：**最小化到托盘后，「显示窗口」点不动、「退出」也退不掉**，
只能从任务管理器里结束进程。

### 根因

不是托盘事件没到，而是**事件到了却送不到窗口**：

eframe 只在「画一帧」的时候处理 `egui::ViewportCommand`（显示 / 聚焦 / 关闭），
而一帧的前提是 Windows 给窗口发 `WM_PAINT`。窗口一旦被
`set_visible(false)` 藏起来，就再也不收 `WM_PAINT`，于是**再也不出帧**，
所有排队的视口命令（`Visible(true)`、`Close`）永远没人执行——
托盘菜单里点什么都只是「命令进了队列」，死路一条。

此外还有第二个问题：`AgyApp::update()` 和托盘监听线程**同时**消费同一对全局
托盘事件队列，谁先轮询谁吞掉事件。

### 改动

- 新增 `src/win.rs`：直接用 Win32 操作本进程自己的窗口
  （`ShowWindow` + `SetForegroundWindow` 显示并聚焦，`PostMessage(WM_CLOSE)`
  走正常关闭流程），不再依赖已经停摆的帧循环。这是原生托盘程序（含 Tauri）
  的通行做法。
- `src/tray.rs`：监听线程成为托盘事件的**唯一**消费者；「显示窗口」先经 Win32
  把窗口叫醒，再补发视口命令让 egui/eframe 的窗口状态在下一帧对齐；
  「退出」发 WM_CLOSE，让 winit 收到正常的 `CloseRequested`、eframe 干净退出
  （含 `on_exit` 与状态保存），并加了超时兜底，避免再出现「只能任务管理器杀」。
- `src/main.rs`：移除重复的托盘轮询；恢复窗口后有一段短暂宽限期，
  忽略可能残留的「窗口已最小化」标志，避免窗口刚被拉起又被立刻收回去。
- 新增 `scripts/verify_tray.ps1`：托盘链路端到端回归自测。

### 验证

```powershell
cargo build --release --target x86_64-pc-windows-msvc
pwsh -File scripts/verify_tray.ps1
```

预期输出：

```
[PASS] 窗口与托盘图标已创建
[PASS] 最小化后收进托盘（窗口不可见）
[PASS] 托盘「显示窗口」能重新拉起窗口 — 菜单项 id=1001
[PASS] 托盘「退出」能结束进程 — 菜单项 id=1003 退出码=0
```

对照验证：把 `src/tray.rs` 退回 alpha.3 的写法（只发视口命令、不碰 Win32），
第 3、4 项即 FAIL——与用户报的现象完全一致。

## 未发布（Unreleased）

仓库工程化改动，不影响程序行为：

- **CI 正式启用**：工作流从 `docs/ci/build.yml` 迁到 GitHub 认的标准位置
  `.github/workflows/build.yml`。推送 `main` 或 tag（`v*`）自动在 `windows-latest`
  上构建 Windows x64 成品；推 tag 时自动把 `AgyLite.exe` 与 `AgyLite.exe.sha256`
  挂到对应 Release。
- README 同步更新 CI 说明与项目结构树（不再需要手动复制工作流文件）。
- **截图脱敏 + 缩小**：README 里的界面截图原来直接带着本机绝对路径
  （`C:\Users\<账户名>\AppData\Local\Programs\antigravity\Antigravity.exe`），
  而仓库是公开的，等于把 Windows 账户名发出去。现在：
  - 新增 `scripts/redact_screenshots.ps1`：在指定文字行里定位那串路径，用同字体同色重绘成
    `C:\Users\***\AppData\Local\Programs\antigravity\Antigravity.exe`，随后等比缩到
    600px 宽并转成 JPEG（质量 90）；
  - `scripts/capture_screenshots.ps1` 抓完图自动调用它，原始 PNG 落在
    `docs/assets/screenshots/_raw/`（已 gitignore），仓库里只留脱敏后的 `*.jpg`；
  - 三张图从 775×750 的 PNG（合计 404 KB）缩到 600×581 的 JPEG（合计 167 KB），
    仓库体积和 README 排版都变小，界面文字仍然清晰。
- 新增 `docs/HANDOVER.md`：单一入口的交接文档（现状、阻塞清单、验证命令与期望输出、
  交付物地图、行动清单、红线、术语与环境陷阱）。
- **清理 git 历史**：早期提交（`7419136` 及之后）里的原始截图含本机绝对路径，
  已用 `git filter-branch` 从所有历史提交中剔除并强制推送 `main` 与 `v2.0.0-alpha.4` tag，
  两个 Release 保留（资产不变）。重写后所有提交 SHA 变化，已克隆过旧仓库的人需要
  `git fetch origin && git reset --hard origin/main`。
