# crossh

基于 [gpui](https://github.com/zed-industries/gpui) 的本地优先终端工作环境（macOS / Linux / Windows），
以项目目录组织多会话本地终端为核心，Git Viewer、Note 为独立二进制。

## 特性

- **本地终端 / 项目管理**：以项目目录组织多会话本地终端；项目、标签页、递归分屏树（行/列 + 比例）、焦点与 pane cwd 由常驻进程 `crossh-daemon`（零 `gpui` 依赖的 `crossh-session` crate，拥有 PTY 与输出环形缓冲）持有并持久化到 `daemon/workspace.json`。GUI 只消费快照、按 `PaneId` 维护终端视图（见 `src/features/workspace/registry.rs`）：关窗口/退出 GUI 不结束会话（只 detach），daemon 重启后布局原样恢复、会话按 pane 重建；侧栏以项目为核心。CLI：`crossh open <path>` 先在 daemon 中打开/激活项目再唤起 GUI、`crossh ls` 列会话（`ID ROLE ALIVE PROGRAM PROJECT TAB PANE CWD`，临时会话层级列为 `-`）、`crossh run -- <cmd>` 跑一次性命令并原样返回退出码、`crossh capture <id>` 抓取回放、`crossh daemon [status|start|stop]` 管理属主进程（stop 结束全部会话但保留布局）。
- **Git Viewer**：独立二进制 `crossh-git`，提供变更列表、staging/unstage、commit、push/pull 与远端分歧同步，状态栏实时展示 Git 状态，`cmd-r` 刷新。
- **Note**：独立二进制 `crossh-note`，本地 SQLite（WAL + FTS5 + 触发器同步，见 `crates/crossh-note/src/lib.rs`）存储，全文检索把 FTS 与正文子串两条路径取并集（中文无需专用索引），再按置顶 → 命中次数 → 首次命中位置 → 更新时间排序；支持置顶，零 `gpui` 依赖的纯逻辑层。
- **系统监视 / Scratch 终端**：系统指标常驻面板与随手 Scratch 终端，作为工作区内置视图，不阻塞主工作区。
- **链接预览**：终端链接开在悬浮卡片里（macOS WKWebView / Windows WebView2 原生子视图，卡片外框、地址栏、`Esc` 与浮层避让由 GPUI 负责），创建失败或 Linux（为不引 GTK/WebKitGTK 而未接）回退系统浏览器。
- **设置与常驻友好**：语言（zh/en）、Zed 终端字号、滚动回退行数、启动时检查更新，持久化到配置根的 `settings.toml`（默认 `~/.config/crossh[-dev]`，`CROSSH_CONFIG_DIR` 直接指定根目录，须为绝对路径，相对路径按 cwd 解析不稳定勿用；Windows 下配置目录/文件不设显式 ACL）；daemon 布局在 `<root>/daemon/workspace.json`；日志裁剪（`/tmp/crossh/run.log`）、panic 现场保留、空闲内存 ~70MB（粗略估计，仓库内无实测依据）。
- **Remote Crossh（局域网直连）**：默认关闭的局域网监听（`0.0.0.0:42731`）+ TLS 1.3 + 证书指纹固定 + 256-bit 令牌。两端都在「设置 → 远端」图形化操作：daemon 所在设备打开「允许局域网连接」并「复制配对串」或生成临时 4 位配对码，当前设备导入配对串或输入配对码即可直连其会话与工作区；也可改用等价 CLI（`crossh daemon remote on/off/pair/code`、`crossh remote add/add-code/list/use`）。配对码由 `crossh.xcrong.me` Worker 的 Durable Object 暂存含令牌的完整配对串（最多 3 分钟，兑换或到期自动删除）、一次性兑换并按来源 IP 与全局窗口限流；daemon 上报本机持久化的匿名 device id 以便统计使用量。回环监听与本地单机行为不变，远端连接禁止 `Shutdown`，协议帧与版本保持 v3。
- **远程更新**：设置页从 HTTPS release manifest 检查版本，按平台下载并校验 SHA-256 与 Ed25519 签名（缺失/无效签名一律拒绝，），再交给随应用分发的独立 updater 完成替换和重启。

## 构建与运行

```bash
# 需要 Xcode Command Line Tools + Rust (edition 2024)
cargo run            # 开发模式（日志同时 tee 到 stderr）
cargo run --release  # 发布模式

# 打开当前目录的 Git Viewer；也可以传入一个目录
crossh git
crossh git ~/Code/draw-backend

# 在 daemon 中打开/激活项目，回执成功后再聚焦或启动 GUI；裸 `crossh` 仅聚焦已有实例
crossh open ~/Code/draw-backend
# 与子命令同名也无需转义
crossh open git
```

`crossh open` 先向 daemon 提交打开操作并等待工作区修改回执，成功后才聚焦已有实例或启动 GUI；路径不存在或回执超时会以非零状态退出，不启动 GUI。升级后旧协议的 daemon 仍在运行时，按需拉起的客户端会先停掉它再启动当前版本：旧会话结束，工作区布局保留。

`crossh daemon status` 只读探测：运行中打印 `running (N sessions, port P)` 与 `workspace: N projects, N tabs, N panes`；协议不兼容打印 `incompatible: found vN, expected vM; run crossh daemon stop`；未运行打印 `not running`（端口文件残留时带 `(stale port file)`，能读到原因时追加 `: <reason>`）。`crossh daemon stop` 结束全部会话并保留工作区布局。

Git Viewer 提供变更列表、staging/unstage、commit、push/pull 与刷新，状态栏同步显示与远端的分歧；`cmd-r` 刷新。

Remote Crossh 用法（两端 crossh 协议版本须一致）：

1. 在 daemon 所在设备打开「设置 → 远端」，开启「允许局域网连接」（可用步进器调整端口，默认 `42731`），点「复制配对串」或「生成配对码」。
2. 在当前设备打开「设置 → 远端」，点「从剪贴板导入配对串」或输入 4 位配对码，随后即可使用远端工作区；「使用本机 daemon」切回本地。

等价 CLI：

```bash
# 在被连接的设备（daemon 所在机器）
crossh daemon remote on                  # 输出 crossh-remote://<host>:<port>#<指纹>@<令牌>
crossh daemon remote pair                # 再次打印当前配对串
crossh daemon remote code                # 生成 3 分钟有效的 4 位配对码
crossh daemon remote off                 # 关闭监听、断开远端连接并使旧配对串失效

# 在当前设备
crossh remote add mac 'crossh-remote://192.168.0.101:42731#...'
crossh remote add-code mac 1234          # 用 4 位配对码换取并保存远端绑定
crossh remote use mac                    # 切到远端；crossh remote use local 切回本机
crossh remote list                       # 只显示名称/地址/指纹，不显示令牌
```

配对即授予目标设备的命令执行权限；配对串与凭证仅当前用户可读、不写日志。4 位配对码只在 3 分钟内有效、兑换一次即作废，但本质仍是短码：任何拿到有效配对码的人都能从 `crossh.xcrong.me` 换到完整配对串（含令牌）并获得同等命令执行权限，请只向可信设备展示。**生成配对码会把含令牌的完整配对串上传到 `crossh.xcrong.me` 的 Durable Object 暂存**，服务端在兑换成功时立即删除、在到期后自动清理，不长期保留令牌；不想把令牌交给该服务时请直接复制配对串并通过局域网/已有 VPN 显式导入。配对码服务只是配对串的临时存储柜，不解决 NAT 穿透。Windows 首次监听会弹防火墙授权，macOS 会弹「本地网络」权限，需允许后局域网设备才能连入；跨公网请使用 VPN / Tailscale，不建议直接暴露端口。

发布包会同时包含 `crossh`、`crossh-git`、`crossh-note`、`crossh-daemon`、`crossh-updater` 和共享的 `crossh-assets/` 资源目录（三平台一致，见 `scripts/package.sh` / `package-linux.sh` / `package-windows.ps1`）。`crossh git`
会优先启动安装目录旁边的 `crossh-git`，所有子程序共用同一份字体、图标和主题资源，
因此 Git Viewer 不需要加载完整的终端和工作区功能。

打包为未签名 `.app`（当前没有 Developer ID）：

```bash
scripts/package.sh          # 本机架构（aarch64），输出 dist/crossh.app 与 dist/crossh-<version>-<arch>-macos.zip
open dist/crossh.app
```

三平台发布产物由 [.github/workflows/release.yml](.github/workflows/release.yml) 构建：macOS `.app` zip（aarch64）、Linux `tar.gz` + AppImage + `AppImage.tar.gz`（AppImage 与 `install.sh` 一键安装包）+ `.deb` / `.rpm` 发行版原生包（x86_64/aarch64）、Windows zip + Inno Setup 安装程序 `*-setup.exe`（x86_64，aarch64 为 optional experimental）。安装程序与 zip 内容一致，默认 per-user 安装到 `%LOCALAPPDATA%\Programs\crossh`（免 UAC，开始菜单 + 卸载器，可选加 PATH/桌面快捷方式）；后续自更新仍走 zip 通道原地替换 exe，无需重跑安装程序。每个 release 同时生成 `stable.json`，由 [scripts/generate-update-manifest.sh](scripts/generate-update-manifest.sh) 根据实际产物的大小、SHA-256 与 Ed25519 签名自动生成。更新设计、平台替换策略与签名校验（v0.16.4 已落地）见 [docs/remote-update-plan.md](docs/remote-update-plan.md)。
当前版本的 macOS 包不做 Apple 签名，Windows 安装程序也不做代码签名，不承诺绕过 Gatekeeper / SmartScreen 或提供公证；远程更新负责验证 HTTPS、目标平台、版本、文件大小、SHA-256 与 manifest Ed25519 签名。

## 快捷键

| 快捷键 | 功能 |
| `Cmd/Ctrl+T` | 新终端标签（复制当前标签的目标） |
| `Cmd/Ctrl+W` | 关闭当前标签 |
| `Cmd/Ctrl+Tab` / `Cmd/Ctrl+Shift+Tab` | 切换标签 |
| `Cmd/Ctrl+1..9` | 跳到第 N 个标签 |
| 侧栏搜索框回车 | 打开项目 |

目录真相以 `ls crates`、`ls src/bin`、`Cargo.toml [workspace] members` 为准，不在此处重复完整树；打包入口见 `scripts/package.sh` / `package-linux.sh` / `package-windows.ps1`。

依赖方向保持单向：`crossh-core`、`crossh-shortcuts`、`crossh-assets`、`crossh-note`、`crossh-terminal`、`crossh-session` 和 `crossh-update` 不依赖 GPUI；`crossh-ui`（含调色板 `palette`）将 `crossh-assets` 适配为 GPUI 的资源源；根 package 的 GPUI feature adapter 依赖这些 crate；`workspace` 只把 daemon 快照投影为 `PaneId → TerminalView`，自身不持有布局。可重复执行的分层检查位于 `scripts/check-architecture.sh`。

UI 图标统一放在 `crates/crossh-assets/assets/icons/`，由 `crossh-assets`
自动嵌入。图标引用必须通过 `crossh_ui::icons::IconName`，不要在业务视图中
直接写 `icons/<name>.svg`；资源包的单个测试会校验所有声明图标和嵌入文件。

技术栈：Zed `gpui`、`terminal`、`task`（UI、PTY、终端模拟和 shell 进程）；Crossh 本地裁剪的 `terminal_view` 基础（渲染和交互）以及薄宿主（生命周期、焦点和工作区边界）；`tokio`（2 worker 常驻）；`crossh-note`（`rusqlite` bundled + SQLite WAL + FTS5 + 触发器同步，见 `crates/crossh-note/src/lib.rs`）提供本地笔记持久化与全文检索，`crossh-git` / `crossh-note` / `crossh-daemon` / `crossh-updater` 均为独立二进制（`crossh-daemon` 的入口在 `crates/crossh-session/src/main.rs`）。`alacritty_terminal` / `vte` 由 Zed `terminal` 间接使用，Crossh 不再直接维护另一套生产终端实现。
## 路线图

终端能力已冻结：后续终端变更以 bug 修复驱动，不再规划新协议能力。已实现的规划外补强：设置面板、i18n。
未落地的 stretch 项（均与终端协议无关）：

- 标签拖拽排序
- 多窗口、浅色主题

## 许可证与致谢

GPL-3.0-or-later。交互式终端使用 Zed 的 `terminal` 基础设施，并将 Zed `terminal_view` 的必要 `TerminalElement` 与 APCA 辅助代码按固定 Zed revision（记录在 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）本地裁剪维护，以避免引入编辑器、LSP 和工作区应用层依赖；Crossh 自有代码只提供薄宿主和工作区适配。具体依赖、源代码归属和许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。UI 图标为 [Lucide](https://lucide.dev/) 1.27.0 官方 SVG；应用图标为自绘。
