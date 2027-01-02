# Proposal

## Why

remote crossh 已让本地 GUI 复用远端 daemon 的工作区、终端、Git 与笔记，但远端设备上只监听 `127.0.0.1` 的开发服务（例如 3417 端口的本地 Web 服务）仍需要额外 `ssh -L` 才能从本机访问。复用现有已配对的 LAN TLS 通道增加端口转发后，访问本机 `127.0.0.1:3417` 即可到达远端设备的回环端口，不依赖 SSH 或额外守护进程。

## What Changes

- 新增可协商能力 `port-forward-v1` 与追加帧 `ForwardOpen` / `ForwardOpened` / `ForwardData` / `ForwardClose`；仅已配对的 LAN TLS 远端连接且双方协商出该能力时生效，旧 daemon 不启用、不绑定本地监听端口。
- 远端 daemon 收到转发打开请求后只连接自身回环 `127.0.0.1:<remote_port>`，通过已认证 TLS 连接双向转发字节，支持 TCP 半关闭；拒绝未协商能力、回环连接或已绑定会话的连接。
- 每个远端绑定可在设置页 Remote 面板配置端口转发规则（`local_port` → `remote_port`，本地监听固定 `127.0.0.1`）并查看状态；规则保存于 `remote.toml` 的 `port_forwards`（按绑定名索引），兼容旧配置，同名重新配对保留规则，移除绑定同步删除规则。规则在对应远端握手协商具备能力时生效，与活动工作区无关；绑定移除或目标身份变化时停止旧监听。

## Capabilities

### New Capabilities

- 无新增 capability 路径；端口转发属于现有 `remote-crossh` 能力边界。

### Modified Capabilities

- `remote-crossh`: 新增端口转发的能力协商、固定回环目标、TCP 半关闭、配置持久化/校验、监听器生命周期与错误可见性要求。

## Impact

- 协议与 daemon：`crates/crossh-session/src/{handshake.rs,protocol.rs,client.rs,serve.rs}` 追加能力标志、转发帧与 daemon 侧转发处理；新增 `crates/crossh-session/src/port_forward.rs`（在 `lib.rs` 导出）承载监听器、隧道与规则监督器；`remote.rs` 扩展 `RemoteConfig` 的转发规则配置、宽松加载校验与错误诊断。
- 主应用与设置：`src/features/workspace/shell/` 新增端口转发对账/状态并与 `AppShell` 启动、握手能力落地、`sync_remote_workspaces`、退出清理接入；`src/features/settings/{remote.rs,window.rs}` 增加规则增删、配置错误与状态显示；`locales/zh-CN.yml`、`locales/en.yml` 增加文案。
- 配置兼容：`RemoteConfig` 新增默认空字段，现有 `RemoteConfig` 结构体字面量需同步（`src/bin/crossh-git.rs`、`src/bin/crossh-note.rs`、`src/features/workspace/shell/workspaces.rs` 测试等）；旧 `remote.toml` 缺省兼容，但旧版本 GUI 重写配置时会丢弃未知的 `port_forwards` 字段（详见设计迁移说明）。
- 文档与测试：更新 `docs/architecture.md` 与相关 README；补充协议/daemon/客户端隧道/监督器/配置/设置 UI 与真实 daemon/TLS 集成定向测试。
