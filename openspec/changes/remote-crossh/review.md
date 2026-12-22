# Review: remote-crossh

- 评审日期：2026-12-22
- 评审对象：`proposal.md` / `specs/remote-crossh/spec.md` / `design.md` / `tasks.md` / `.openspec.yaml`
- 结论：**通过**
- 核对方式：源码逐条核对（`rg`，本机无 ast-grep，`/usr/bin/sg` 为 newgrp 而非 ast-grep，按 `AGENTS.md` 允许回退）+ `openspec validate remote-crossh`（通过）。不采信提案自述。

## 行为主张核对

| 主张 | 证据 | 结论 |
| --- | --- | --- |
| daemon 只绑定回环、发现依赖本机 `daemon.port` | `crates/crossh-session/src/instance.rs:196` `TcpListener::bind("127.0.0.1:0")`；`instance.rs:52-70` `DaemonAddr`/`read_daemon_addr` | 成立 |
| 客户端连接地址写死 `127.0.0.1` | `crates/crossh-session/src/client.rs:182,379,780,800,828` | 成立 |
| 令牌为同机强度、非 CSPRNG | `crates/crossh-session/src/main.rs:83-87` `DefaultHasher` + 8 字节 `/dev/urandom` 混入，与 `handshake.rs:96-108` 的 `verify_handshake` | 成立，局域网必须替换（tasks 1.2） |
| 现有帧协议与 `Shutdown` 处理可零协议改动复用 | `protocol.rs:24-90`（`MessageKind` 止于 24）、`handshake.rs:96-115`、`serve.rs:773-783` `handle_shutdown` 发 `MessageKind::Error` 需补远程分支 | 成立；`handle_shutdown` 当前不发 Error，tasks 2.2 已指定改造 |
| 本地路径存在性检查与远端 availability 判定 | `src/features/workspace/shell/workspace_connection.rs:343-344` `normalize_local_cwd`；`crates/crossh-session/src/workspace_actor.rs:685,707,719` `ProjectRootMissing` / `CwdMissing` | 成立，远端模式可仅跳过本地检查 |
| 连接入口清单 | `workspace_connection.rs:42`、`daemon_link.rs:100`、`src/infrastructure/tray.rs:283`、`src/app/session.rs:123,165,266` | 初版遗漏 `session.rs`，见 F1（已关闭） |
| 依赖复用 | `Cargo.lock`：`quinn 0.11.12`、`rustls 0.23.46`、`tokio-rustls 0.26.6`、`ring`、`getrandom`；`crates/crossh-update/Cargo.toml` 已用 `getrandom` | 成立；新增仅 `rcgen` 与 `tokio-rustls` 直依赖 |
| 配置根与权限工具已存在 | `crates/crossh-core/src/config/mod.rs:29-31,94-118,140-185`（`config_root`、`restrict_dir`、`restrict_file`、`atomic_write`） | 成立，凭证落盘应复用而非新写 |

## 发现

### F1（已关闭，P1）任务清单遗漏 CLI 连接入口

`tasks.md` 3.3 初版只列 GUI/terminal-view/tray 三处连接入口，但 `src/app/session.rs:123`（`run_open_command` 经 `ensure_daemon` + `Client::connect_to`）与 `src/app/session.rs:266`（`run_ls_command` 经 `Client::connect`）也会绕过远端配置；`src/app/session.rs:165` 的 `daemon_ready_status` 属于本地 `daemon status` 只读探测，应保持本地语义。

处理：已在 `tasks.md` 3.3 补入 `session.rs:123/266` 并显式排除 `session.rs:165`。

### F2（已关闭，P2）`review.md` 门禁前置

`AGENTS.md — OpenSpec Change Review Gate` 要求 apply 前存在本文件且结论非「不通过」。本次评审已落盘，满足门禁。

## 规范质量核对

- `specs/remote-crossh/spec.md` 全部以可观察行为表述（开关、配对串语法、错误码、连接后的会话/快照表现），未写实现步骤；场景覆盖成功、失败、撤销与恢复。
- `proposal.md`、`design.md`、`tasks.md` 职责分离：proposal 述 Why/范围/影响，design 定决策与取舍，tasks 定可验证交付，未互相复述。
- 与 `openspec/changes/remote-workspace/` 的关系在 proposal 中明确，无冲突的能力路径或 spec 文件。
- `openspec validate remote-crossh` 通过。

## 必须关闭的条件

无。可进入 `openspec apply remote-crossh` 与实施。
