# Tasks

## 1. 协议与 daemon 转发端

- [x] 1.1 在 `crates/crossh-session/src/handshake.rs` 追加 `PORT_FORWARD_V1 = "port-forward-v1"` 能力常量（含不支持时怎么办注释），加入 `server_capabilities` / `client_capabilities` 与两端声明断言；在 `protocol.rs` 追加 `ForwardOpen = 30`、`ForwardOpened = 31`、`ForwardData = 32`、`ForwardClose = 33` 与 `ForwardOpenRequest { port: u16 }`，保持协议版本 3 与未知 kind 跳过语义，补 `from_u8`/序列化单测。
- [x] 1.2 在 `crates/crossh-session/src/serve.rs` 实现 daemon 转发：连接状态记录 `remote && 协商具备 port-forward-v1`；`ForwardOpen` 仅接受未绑定会话/工作区/已有转发的专用连接，校验能力（未协商或本机回环回固定 `capability_required`）、畸形/零端口（`bad_request`）、仅连接 `127.0.0.1:<port>`（5s 超时，失败 `forward_connect_failed`）；成功后回 `ForwardOpened`，主循环处理 `ForwardData` 写目标、后台任务读目标发 `ForwardData`/EOF 发 `ForwardClose`，`ForwardClose` 执行目标写半端半关闭，`disconnect`/错误时 abort 读任务并释放目标；转发激活后锁定连接，其他 kind 回 `bad_request`。
- [x] 1.3 补 daemon 定向测试（真实连接/单元）：协商成功后经回环目标双向转发与半关闭；未协商、本机回环连接、令牌错误、端口 0/畸形、目标不可达、已绑定会话连接、转发模式混用其它帧均被正确处理；断开/`ForwardClose` 清理任务与目标；日志捕获断言不含 token 与载荷。
- [x] 1.4 更新 `crates/crossh-session/README.md` 的协议/`serve` 边界说明，记录 `port-forward-v1`、转发帧、回环目标与专用连接语义。

## 2. 配置与客户端隧道/监督器

- [x] 2.1 在 `crates/crossh-session/src/remote.rs` 追加 `PortForwardRule { local_port, remote_port }`、`PortForwardLoadError` 与 `RemoteConfig { port_forwards: BTreeMap<String, Vec<PortForwardRule>>, #[serde(skip)] port_forward_errors: Vec<PortForwardLoadError> }`；实现规则校验（两端 1..=65535）、`add_port_forward`（拒绝同绑定重复 local_port）、`remove_port_forward`；`load_config_in` 改为先解析 `remotes`/`active` 再用 `toml::Value` 逐项宽松解析规则（零端口/越界/非数字/重复记录诊断并跳过，不丢弃其他绑定与合法规则），`RemoteConfig::remove` 同步清理规则，同名重新配对保留规则；同步更新 `RemoteConfig` 结构化字面量调用点（`src/bin/crossh-git.rs`、`src/bin/crossh-note.rs`、`remote.rs`/`workspaces.rs` 测试等）。
- [x] 2.2 补 2.1 测试：旧 `remote.toml` 缺字段兼容、TOML 往返、非法/零端口/越界/非数字/同绑定重复的诊断与合法部分保留、移除绑定清理、同名重配保留、编辑规则不改变 `RemoteBinding` 身份、`add_port_forward` 拒绝重复/非法端口。
- [x] 2.3 新增 `crates/crossh-session/src/port_forward.rs` 并在 `lib.rs` 导出（零 GPUI）：实现 `PortForwardRule` 相关 `ForwardJob`/`ForwardPlan`/`ForwardEvent`、`run_port_forward`（绑定 `127.0.0.1:local_port`、逐连接 TLS+Hello 校验协商 `port-forward-v1` 后才发 `ForwardOpenRequest`、5s 等待 `ForwardOpened`、16 KiB 块帧转发、本地/远端各自读写半端拆成独立方向任务避免满双工死锁、`ForwardClose` 方向性半关闭、错误事件、监听器持续运行与 shutdown 清理）与 `run_supervisor`（按完整 `ForwardJob` 差异停止并 await/abort 旧任务释放监听后再启动新任务、清理已结束任务、`BindFailed` 后下一次 plan 可重试、发 `Stopped`）。
- [x] 2.4 补 2.3 fake TLS 服务器测试：未协商能力不发 `ForwardOpen`；回环目标双向回显；超过 socket 缓冲的大负载同时双向传输不死锁；本地半关闭后响应完整返回；绑定地址仅 `127.0.0.1`；端口占用报错且不改端口；同端口替换旧任务不出现 EADDRINUSE；`BindFailed` 后重试可恢复；shutdown 后拒绝新连接；daemon 错误/远端不可达关闭本地连接并保持监听、远端恢复后新连接成功。
- [x] 2.5 增加真实 daemon/TLS 集成测试（使用临时 `CROSSH_CONFIG_DIR`/`CROSSH_CACHE_DIR` 与随机回环端口，不占用固定 3417）：启动真实 daemon 与回环 echo 服务，经转发访问本机随机回环端口完成双向传输与半关闭；验证未协商/本机回环/令牌错误请求被拒且不连接目标、端口 0/目标不可达错误、daemon 转发不影响工作区/会话、日志不含 token/载荷；验证本地槽位/本机 daemon 不绑定端口、远端不可达恢复后新建连接恢复、能力降级/目标变化由监督器重新评估。

## 3. 主窗口监督器与设置面板

- [x] 3.1 新增 GUI 端口转发模块（`src/features/workspace/shell/port_forward.rs` 或同层）与 `AppShell` 状态：事件通道/收集任务、supervisor 任务与 plan 发送端、`forward_next_id`、按完整 `RemoteBinding`+规则记录 job（复用 id 仅在完整绑定不变时）、`port_forward_status`（含 `WaitingForCapability`/`Unsupported`/`Invalid`/`Starting`/`Running{last_error}`/`Error`）；`reconcile_port_forwards` 在 `AppShell::new`、`run_slot_connection` 应用能力后、`sync_remote_workspaces` 后运行，按槽位 `supports(PORT_FORWARD_V1)` 启停/按完整绑定身份换 id 重启，忽略非当前 job id 事件，与活动工作区无关；`begin_shutdown` 停掉监听。
- [x] 3.2 补 3.1 测试（纯逻辑与/或 GPUI）：无能力/等待握手不启动不绑定；协商后启动；能力移除/降级停止旧监听；修改规则仅增删对应 job 不重连槽位/不清会话；同指纹换 host/port/token 与同名换指纹均停旧启新且旧事件不影响状态；端口冲突状态隔离且其他规则保留；与活动工作区切换无关；退出停止监听。
- [x] 3.3 在 `src/features/settings/{window.rs,remote.rs}` 的 Remote 面板增加端口转发：绑定下拉、本地/远端端口 `LineInput`（数字过滤、最多 5 位）、添加按钮、按绑定列出规则与状态（等待能力/不支持/启动中/监听中/最后错误/非法与 `port_forward_errors`）、移除按钮；`window.rs` 提供 `pub(crate)` 只读状态 helper 供 `remote.rs` 读取 `shell`；添加/移除校验失败写入 notice 且不保存，成功持久化并触发 `sync_remote_workspaces`/对账；`locales/zh-CN.yml` 与 `locales/en.yml` 增加对称文案；补非法输入不保存/重复拒绝/状态展示测试与现有 key 对齐测试验证。
- [x] 3.4 接入 GUI 生命周期/错误可见性验证：端口冲突、配置非法、远端不可达/恢复状态进入 `AppShell.port_forward_status` 且设置面板可读；编辑规则不重置远端槽位连接与现有会话；移除绑定/退出释放监听；无头环境记录实际回环访问由集成测试替代。

## 4. 文档与验证门禁

- [x] 4.1 更新 `docs/architecture.md` 新增端口转发能力/协议/回环目标/半关闭/生命周期/配置与回滚限制说明，并同步相关 README。
- [x] 4.2 运行 `cargo fmt --all -- --check`、`scripts/check-architecture.sh`、`openspec validate remote-port-forward --strict`、定向测试（`cargo test -p crossh-session --lib`、`cargo test -p crossh-session --test remote_data`、新增转发集成测试、`cargo test --bin crossh`）与 `cargo clippy`（改动 crate/bin，`-D warnings --force-warn clippy::too_many_lines`）；将实现/测试证据补入 `review.md` 并关闭追加条件。
