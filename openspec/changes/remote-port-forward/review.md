# Review: remote-port-forward

## 评审记录（2027-01-02，规划评审）

- 评审对象：`proposal.md`、`specs/remote-crossh/spec.md`、`design.md`、`tasks.md`。
- 评审方式：对照真实代码的只读评审（验证 `protocol.rs`、`handshake.rs`、`client.rs`、`serve.rs`、`remote.rs`、`workspaces.rs`、设置页与 `AppShell` 现状）。
- 初次结论：**带条件通过**；以下 must-fix 条件在进入实现前须落实到规划产物并记录于此。
- 复核结论（2027-01-02）：修订后的规划产物已关闭全部 must-fix 条件，复核 **通过**；实现阶段按 `tasks.md` 4.2 补充测试证据，归档前最终复核。

### Findings

1. **P1 任务键/事件身份不完整**：`design.md` 初稿任务键仅按 `(name, fingerprint, rule)`、事件仅含规则；`RemoteBinding` 相等性包含 host/port/fingerprint/token，同指纹换 host/令牌或换地址时旧监听不会停止且会继续拨旧地址。
2. **P1 客户端隧道满双工死锁**：单任务 `select!` 分支内 await 写 TLS/本地 socket，任一方向阻塞会阻止反方向排空；且 EOF 即整条关闭会截断 TCP 半关闭响应。
3. **P2 `remote.toml` 加载校验缺失**：`load_config_in` 反序列化失败会整体回退空配置；手工写入越界/非数字端口会拖垮全部绑定与规则，重复 `local_port` 未在加载侧拒绝并产生竞争/静默去重。
4. **P2 监听器替换顺序与失败任务清理未定义**：旧任务 stop+abort 后立即 bind 同端口存在 EADDRINUSE 竞态；`BindFailed` 后任务表残留导致不重试或无法恢复。
5. **P2 TCP 半关闭语义未定义**：初稿 EOF 即关闭整条隧道，会截断请求-响应半关闭场景。
6. **P2 转发连接未锁定**：`ForwardOpen` 成功后仍可混用 `Create`/`WorkspaceAttach`/Git/Note 帧；`disconnect` 清理顺序未写明。
7. **P2 tasks/spec 覆盖遗漏**：降级/能力缺失后停监听、远端恢复重试、规则冲突隔离、日志脱敏、本地槽位不绑定、UI 非法输入不保存、测试隔离；`RemoteConfig` 新字段字面量调用点（`crossh-git.rs`、`crossh-note.rs`、`workspaces.rs` 测试）与 `lib.rs` 模块导出未列出。
8. **P3 文档一致性**：初稿行号引用偏差（`handle_conn` 在 `serve.rs:624`、`MAX_FRAME` 在 `protocol.rs:14`、未知 kind 在 `protocol.rs:215`、`sync_remote_workspaces` 在 `workspaces.rs:283`）；`localhost` 文案与仅绑定 `127.0.0.1` 不一致；旧 GUI 重写 `remote.toml` 会丢弃 `port_forwards` 的回滚限制未说明；UI 状态缺 `WaitingForCapability` 且从兄弟模块访问 `SettingsWindow.shell` 私有字段不可行；proposal/design/tasks 存在重复表述。

### Must-fix 条件

1. 监督器任务键/事件覆盖完整 `RemoteBinding` 目标身份（host/port/fingerprint/token），同指纹换 host/令牌停旧启新；事件带 job id 并在对账时隔离旧事件与旧状态。
2. 客户端隧道改为两方向独立读写任务/半端，避免满双工死锁；实现并测试 TCP 半关闭语义。
3. `remote.toml` 加载侧逐规则宽松校验并记录诊断（零端口/越界/非数字/重复不启动监听、不影响其他绑定与合法规则）。
4. 监督器停止旧任务后 await（超时 abort 并 await）释放监听再 bind 新任务；清理已完成/`BindFailed` 任务并定义重试恢复语义。
5. `ForwardOpen` 成功后锁定连接，拒绝其他 kind；`disconnect`/`ForwardClose` 清理目标读任务与 socket。
6. 补齐 tasks 对降级停监听、远端恢复、冲突隔离、日志脱敏、本地槽位不绑定、UI 非法输入不保存、测试隔离与受影响调用点/模块导出的覆盖。
7. 修正文档行号、`127.0.0.1` 文案、回滚持久化限制、UI 状态与 `window.rs` 只读 helper，并减少 proposal/design/tasks 重复表述。

### 条件关闭记录（规划修订，2027-01-02）

| 条件 | 关闭方式 |
| --- | --- |
| 1 | `design.md` 决策 3/4：`ForwardJob` 携带完整 `DaemonAddr`，GUI 仅在完整 `RemoteBinding`+规则不变时复用 job id，事件带 job id 且忽略非当前 id；spec「目标身份变化与能力缺失时停旧启新」；tasks 3.1/3.2 覆盖同指纹换 host/port/token 与旧事件过滤测试 |
| 2 | `design.md` 决策 3：每个隧道拆分为本地/远端两个独立方向任务与读写半端；`ForwardClose` 定义为方向性半关闭；spec「半关闭后反方向响应仍完整返回」；tasks 2.3/2.4 覆盖大流量并发双向与半关闭测试 |
| 3 | `design.md` 决策 2：`load_config_in` 先解析 `remotes`/`active` 再用 `toml::Value` 逐项宽松解析规则，`port_forward_errors` 记录零端口/越界/非数字/重复错误且不影响其他绑定；spec「非法手工配置不影响合法绑定与规则」；tasks 2.1/2.2 覆盖加载与诊断测试 |
| 4 | `design.md` 决策 3：`run_supervisor` 先 stop 并 await（超时 abort 并 await）旧任务释放 `TcpListener`，再启动新任务；清理 `is_finished()` 任务，`BindFailed` 在下一次 plan 可重试；tasks 2.3/2.4 覆盖同端口替换与失败后重试测试 |
| 5 | `design.md` 决策 1：`ForwardOpen` 成功后锁定转发模式，其他 kind 回 `bad_request`；`disconnect`/`ForwardClose` 清理目标读任务与写半端；spec「未协商或回环连接请求转发被拒」；tasks 1.2/1.3 覆盖混用帧、断开清理与日志脱敏测试 |
| 6 | `tasks.md` 1.3/2.5/3.2/3.4 补齐降级停监听、目标恢复、冲突隔离、日志不含 token/载荷、本地槽位不绑定、UI 非法输入不保存/重复拒绝与临时配置/随机端口隔离；proposal/tasks 2.1 列出 `crossh-git.rs`、`crossh-note.rs`、`workspaces.rs` 测试字面量更新及 `lib.rs` 导出 |
| 7 | `design.md` Context 行号修正为 `serve.rs:624`、`protocol.rs:14/215`、`workspaces.rs:283`；proposal/spec 统一 `127.0.0.1` 文案；Migration/Risks 明确旧 GUI 重写 `remote.toml` 会丢失 `port_forwards`；状态增加 `WaitingForCapability`，设置状态读取经 `window.rs` 只读 helper；proposal 移除与 design 重复的 Non-Goals 表述、tasks 改为可执行检查项 |

- 规划修订后复核：`openspec validate remote-port-forward --strict` → `Change 'remote-port-forward' is valid`。
- 以上 7 项 must-fix 已在规划产物中关闭。

### 实现与验证证据（2027-01-02）

实现覆盖全部 19 项 tasks（`tasks.md` 已勾选）：

- 协议/daemon：`handshake::capabilities::PORT_FORWARD_V1`；`protocol.rs` 追加 `ForwardOpen=30`/`ForwardOpened=31`/`ForwardData=32`/`ForwardClose=33`、`ForwardOpenRequest { port }`、`FORWARD_CHUNK=16 KiB`；`serve_forward.rs` 实现能力/专用连接门控、回环目标 5s 超时、方向性半关闭、锁定连接与断开清理；`serve.rs` 分发保持 <2000 行并拆分 `handle_normal_frame`/`handle_locked_forward`。
- 配置/客户端：`remote.rs` 实现 `PortForwardRule`/`PortForwardLoadError`/`RemoteConfig.port_forwards` 宽松加载与增删校验、移除绑定清理、同名重配保留；`port_forward.rs` 实现 `ForwardJob`/`ForwardPlan`/`ForwardEvent`、`run_port_forward`（独立读写半端并发驱动、`ForwardClose` 半关闭、不绑定非回环地址、监听持续恢复）与 `run_supervisor`（await/abort 释放旧监听后再重启、清理完成/失败任务重试）。
- GUI/设置：`shell/port_forward.rs` 实现 AppShell 监督运行时、按完整 `RemoteBinding`+规则对账状态隔离、活动工作区无关、退出空计划停止；`settings/{window.rs,remote.rs}` 增加规则下拉/数字输入/增删/状态与配置诊断展示，`window.rs` 只读 helper 与 shell 观察刷新；中英文 locale 对称新增并通过 key 对齐测试。
- 文档：`crates/crossh-session/README.md` 与 `docs/architecture.md` 已更新协议、回环目标、半关闭、生命周期、配置与旧 GUI 回滚限制。

验证记录（最后编辑后运行）：

- `cargo fmt --all -- --check` → 通过。
- `scripts/check-architecture.sh` → `architecture checks passed`（`serve.rs` 1992 行 < 2000）。
- `openspec validate remote-port-forward --strict` → `Change 'remote-port-forward' is valid`。
- `cargo test -p crossh-session --lib` → 167 passed, 0 failed（含新增 protocol/remote 配置/假 TLS 隧道/监督器 6 项转发测试）。
- `cargo test -p crossh-session --test remote_data` → 2 passed（既有 Git/笔记、scratch 回归）。
- `cargo test -p crossh-session --test remote_forward` → 1 passed（真实 daemon/TLS：能力/回环/令牌/端口 0/畸形/目标不可达/锁定/已附加工作区/断开清理/半关闭/不可达恢复/日志不含 token 与载荷）。
- `cargo test --bin crossh` → 117 passed, 0 failed（含 GUI 对账/事件隔离/规则编辑/本地无规则/settings 解析与状态文案/中英文 key 对齐）。
- `cargo test --bin crossh-git` → 2 passed；`cargo test --bin crossh-note` → 2 passed。
- `cargo clippy -p crossh-session --all-targets -- -D warnings --force-warn clippy::too_many_lines` 与 `cargo clippy --bin crossh --bin crossh-git --bin crossh-note -- -D warnings --force-warn clippy::too_many_lines` → 无错误（仅既有 `remote_data.rs`/`data_protocol.rs`/`crossh-terminal-view::daemon_link.rs`/`shell::init` 的 too_many_lines 警告）。

最终复核结论（2027-01-02）：**通过**。7 项 must-fix 已关闭，实现与测试证据齐全，无未关闭条件；可归档。
