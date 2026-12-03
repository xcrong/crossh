# Design

## Context

现状见 `proposal.md` 与 `docs/architecture.md`：`crossh-session` 已是“daemon 持 PTY + WorkspaceActor，GUI 为字节流客户端”，协议为 `u32 len + kind + payload` 跑在 `127.0.0.1` TCP 上，`MessageKind` 只增、`Unknown` 双向跳过，握手取能力交集。`feed.rs/TerminalModes` 只跟踪 `?1049h/l` 并有 `replay_prelude + redraw_nudge` 自愈全屏。约束：纯逻辑 crate 零 `gpui`，`crossh-session` 不做 VT 网格解析，`main.rs` 薄组装，文件 under 2000 行。修订后 proposal 已定：聚合住 GUI、差分由 GUI 算、布局 revision 只归本地。

## Goals / Non-Goals

**Goals:**

- 连上 Linux 后把远端项目当本地一个项目用：多 daemon 并存、布局统一、断线隔离。
- 高延迟可用：协商到才用高速传输与差分，输入优先，行编辑预测，全屏关预测。
- 远端 Git 只读先行，解析仍在本地。

**Non-Goals:**

- 不做文件双向同步/mount，不做远端 Git 写，不做 workspace CRDT，不做自动发现（仅手动添加设备）。
- daemon 不新增 VT 网格状态，不做服务端渲染快照。

## Decisions

1. **新增 `crossh-link` 做传输抽象，同步进架构执法。**
   `DaemonEndpoint { Local | SshTunnel | Quic }` 收敛原 `client.rs` 直连 `127.0.0.1`，上层会话与工作区连接不变。首版只暴露连接与降级原语，SSH 子进程生死与证书供给细节不进首版 API。备选：各处直连高速传输——否，泄漏传输细节。
   落点：`docs/architecture.md` crate 图与归属补 `crossh-link` 一节，`scripts/check-architecture.sh` 的禁 `gpui` 列表与 workspace lints 检查同步覆盖。

2. **高速传输协商启用，降级语义写死。**
   仅交集含高速传输能力时用高速多流：输入高优、差分低优、心跳独立；否则 MUST 降级兼容传输。降级保留除迁移外的同一语义，输入优先降级时 MUST 上报降级态。迁移靠同一会话标识去重续接。备选：首版写死高速传输——否，企业网与旧端混跑不可用。
   Rationale：漫游与重连收益保留，可用性不依赖 UDP。

3. **丢帧在传输层，差分在 GUI，不破分层。**
   服务端只按序号丢弃被超车中间帧，复用已有字节序号，不解析格子；差分由已持有字节流的 GUI 侧计算并渲染。行编辑开预测、全屏关预测，被超车帧直接丢。备选：服务端持格子快照——否，违背“daemon 不做 VT 解析”且必然与渲染漂移。
   Rationale：流量与手感收益保留，分层零扩张。

4. **布局真相不动，会话真相下放，聚合住 GUI。**
   本地 `WorkspaceActor/revision/并发仲裁` 照旧，`Project.remote?: { host_id, remote_root }` 进 `workspace` 下新 `remote` 模块，身份键为设备与远端根组合；`workspace_actor.rs` 只拥有本地模型。GUI 新模块聚合本地快照与各远端连接状态，远端 revision 若展示 MUST 为每项目独立字段且不参与合并比较。远端可用性走远端探测，远端路径只做词法清理。备选：聚合进 daemon——否，daemon 将持有他 daemon 状态，违背串行仲裁者只拥有本地模型。

5. **远端执行新增受限通道，daemon 侧强制只读。**
   不复用可跑任意命令的会话创建通道，新增受限执行通道，allowlist 仅含只读查询且由 daemon 侧强制；解析仍在 `crossh-core` 原样复用，缓存 owner 定 GUI 侧且不落盘，写操作直接拒绝。备选：复用会话创建通道——否，只读无强制会被绕过；远端全量代理——否，信任边界不可控。

6. **全屏复用现有自愈，终端模式扩张逐个举证。**
   沿用 `replay_prelude + 条件重画请求`，以是否在备用屏为预测总开关；鼠标与焦点等模式跟踪每个新增项须有单测与坏屏用例，否则一律不加；图片协议走文本占位旁路。备选：字节回放重建全屏——否，高延迟必花屏。

## 能力矩阵

- 缺高速传输能力：拒绝迁移，降级兼容传输，保本地可用。
- 缺差分能力：拒绝差分，回退字节回放。
- 缺远端能力：拒绝远端连接并提示升级，本地打开与分屏不受影响。
- 拒绝粒度均为按连接而非按工作区全局；旧端靠 `Unknown` 跳过混跑。

## Risks / Trade-offs

- [Risk] 兼容传输下输入优先无法完全保证 → Mitigation：允许阻塞但 MUST 显示降级态，不静默违背。
- [Risk] 预测回显猜错闪烁 → Mitigation：仅可打印字符与行编辑态预测，控制键与提交直发，任何覆盖输出或模式切换即作废暂定。
- [Risk] 多 daemon revision 展示错乱 → Mitigation：聚合键按设备与 revision 分开展示，不做跨 daemon 比较与合并。
- [Risk] 认证双层配置复杂 → Mitigation：首版保留 SSH 隧道兼容路径，高速配置收敛到一条添加命令。
- [Risk] 旧端把远端字段当本地路径 → Mitigation：远端字段可选，旧端忽略后不触发本地文件判定；无远端能力交集时远端特性直接拒绝。

## Migration Plan

- 协议先行：帧表与兼容字段及能力矩阵先定死，旧端靠跳过混跑；daemon 先上，GUI 后上。
- `crossh-link` 先兼容传输语义跑通，再开高速与差分预测，每步可独立回滚到本地模式。
- 发布跑：同机房低延迟、跨国高延迟、漫游切换三档验证全屏程序与只读视图。

## Open Questions

- 远端 daemon 的证书与令牌绑定与轮换方式未定，不改 spec 语义，实现时按手动添加设备的信任模型收敛。
- `SshTunnel` 子进程生死与端口冲突策略未定，首版只保证本地端点行为不变。
- 高速库版本 pin 与添加命令的具体形态未定，按现有 daemon 状态与打开命令风格收敛。
