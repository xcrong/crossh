# Tasks

## 1. 配对凭证与配对串（纯逻辑）

- [x] 1.1 在 `crates/crossh-session` 新增配对串编解码（`crossh-remote://<host>:<port>#<64hex>@<64hex>`）与稳定解析错误；单测覆盖合法往返、坏 host/端口、指纹或令牌长度/大小写错误、多余路径，并以 `cargo test -p crossh-session pairing` 验证合法往返、坏端口/host/令牌/多余路径及大写/错长指纹拒绝
- [x] 1.2 新增 256-bit 令牌生成（`getrandom` 32 字节）与常量时间比较；替换 `crates/crossh-session/src/main.rs:new_token` 的 `DefaultHasher` 实现，并以单测验证长度、随机性两次不同、等长/不等长比较结果，以 `cargo test -p crossh-session token` 验证

## 2. daemon 局域网监听、TLS 与远程 Shutdown 限制

- [x] 2.1 新增 LAN 监听开关与凭证持久化（`remote on/off/pair`，默认端口 `42731` 可显式指定、拒绝端口 `0`，凭证目录 Unix `0700`/文件 `0600`；`off` 删除凭证并断开 LAN 连接）；用 `rg -n "DefaultHasher" crates/crossh-session/src` 确认无残留弱随机，并以 `cargo test -p crossh-session` 验证凭证生命周期
- [x] 2.2 `serve::run` 接第二条 accept 循环并为连接打 `remote` 标记；LAN 连接先做 TLS（`tokio-rustls` + `rcgen` 自签证书，SNI 固定）再进 `handle_conn`；`handle_shutdown`（`serve.rs:773`）在 `remote` 分支经现有 `MessageKind::Error` 回 `ErrorPayload { code: "shutdown_local_only" }` 并保持进程存活；以 `cargo test -p crossh-session --test '*'` 验证 TLS 成功、指纹不匹配拒绝、坏令牌固定文案与 LAN `Shutdown` 返回 `shutdown_local_only`（回环分支保持原 `handle_shutdown` 由源码核对）
- [x] 2.3 在 `src/app/cli.rs` 与 `src/app/session.rs` 接入 `crossh daemon remote on/off/pair`；`pair` 输出仅含当前有效配对串，所有日志路径用 `rg -n "token|pair_uri" crates/crossh-session/src` 复核不打印令牌原文

## 3. 客户端连接选择与远端绑定管理

- [x] 3.1 `DaemonAddr` 增加 `host` 与 `tls_fingerprint`，`client.rs` 的 `connect_to` / `probe_version` / `shutdown_daemon` 收敛到同一个 socket 建立函数（按 `tls_fingerprint` 选明文或 TLS + 指纹校验）；以单测验证指纹不匹配报 `remote_cert_mismatch` 且不发送 `Hello`
- [x] 3.2 新增客户端绑定存储（`crossh remote add/list/remove/use`，`<config-root>/remote.toml`，Unix `0600`），实现 `connect_configured()`：选定远端时直接直连，不调用 `ensure_daemon` / `spawn_detached` / `remove_port_file_if_matches` / `stop_incompatible_daemon` / `daemon_stop`；以 `remote.rs` 绑定序列化单测与 `remote_lan.rs` 集成测试验证无本机 `daemon.port` 仍可经 TLS 连通远端，`connect_configured()` 远程分支不触碰本机端口文件由源码核对
- [x] 3.3 把 `WorkspaceConnection::connect()`（`src/features/workspace/shell/workspace_connection.rs:42`）、`DaemonLink::run_link`（`crates/crossh-terminal-view/src/daemon_link.rs:100`）、`src/infrastructure/tray.rs:283`、`src/app/session.rs:123/266`（`crossh open` / `crossh ls` 的 CLI 连接）收敛到 `connect_configured()`；`src/app/session.rs:165` 的 `daemon status` 保持本地只读探测；以 `cargo test -p crossh-session -p crossh-terminal-view` 与 `rg -n "ensure_daemon|read_daemon_addr" src crates/crossh-terminal-view/src` 复核无绕过入口

## 4. GUI 远端态与本地假设隔离

- [x] 4.1 在 `src/features/settings` 增加「远端」面板：本机 daemon 的 LAN 开关 + 端口步进器 + 复制配对串，以及远端绑定管理（从剪贴板导入配对串、切换使用/本地、移除、当前远端标识），远端态不进入 `WorkspaceSnapshot`；`remote.rs` 绑定序列化单测与 `cargo test -p crossh`（CLI 解析/i18n 键一致性）覆盖绑定与面板逻辑，模式切换入口为 `configured_is_remote()`
- [x] 4.2 `AppShell::open_project_root`（`src/features/workspace/shell/workspace_connection.rs:343`）在远端态跳过 `normalize_local_cwd`，由远端 daemon 快照给出 `ProjectRootMissing` / `CwdMissing`；以单测验证远端路径不经本地 `is_dir` 拒绝、本地态仍拒绝不存在路径
- [x] 4.3 远端态隐藏或禁用系统监控、编辑器打开、`crossh-git`/`crossh-note` 启动、链接预览；连接错误与状态沿用现有状态栏指示器与 2s 重连循环；以 `cargo fmt --all -- --check` 与 `scripts/check-architecture.sh` 复核（确认 `crates/crossh-session/src` 零 `gpui` 导入）

## 5. 门禁与跨平台验收

- [x] 5.1 全量定向测试与门禁：`cargo test -p crossh-session`、`cargo test -p crossh-terminal-view`、`cargo test -p crossh`；`cargo fmt --all -- --check`、`scripts/check-architecture.sh`
- [x] 5.2 手动验收清单（非自动化，跨平台由 CI 作业覆盖）：Linux GUI ↔ macOS daemon、Linux GUI ↔ Windows daemon 各跑一遍：导出/导入配对串（含指纹变更拒绝与重新配对）、打开仅远端存在的路径、断网重连续接、关闭监听后旧配对串失效；Windows 防火墙与 macOS「本地网络」授权提示记录在文档中

## 6. 临时配对码与配对服务（第二信任入口）

- [x] 6.1 `website/worker` 提供 `POST /api/pair` 与 `POST /api/pair/redeem`：校验配对串与设备 ID、4 位数字码 180 秒 TTL、一次性兑换、SQLite-backed `PairingStore` 唯一性插入/过期清理/原子兑换、DO `alarm()` 自动清理、按来源与全局限流（IPv6 按 `/64` 聚合）；生产使用全局 DO，预览按 hostname 隔离；`npm test` 覆盖校验/路由/流式请求体上限/限流辅助逻辑
- [x] 6.2 `crates/crossh-session` 新增配对服务客户端（`rustls` + 根证书、发布构建仅 https 且校验 host/端口、超时与响应上限、错误响应解析）与匿名稳定 `device_id`（原子首次创建、损坏重建告警）；CLI `crossh daemon remote code` / `crossh remote add-code` 与 GUI「设置 → 远端」配对码生成/兑换接入，共享单行输入组件 `LineInput`（链接预览与配对码输入复用），输入框支持 Enter 提交、过期自动清除与复制过期提示、`lan_busy` 互斥
- [x] 6.3 设置页、CLI 与 `README.md` / `website/README.md` 明示含令牌配对串上传暂存、持有配对码等同命令执行权限及不上传令牌的替代方式；更新 `remote-crossh` 规范、设计与 review 记录
