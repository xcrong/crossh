# Review: remote-workspace

- 评审日期：2026-12-03
- 评审对象：`proposal.md` / `specs/remote-workspace/spec.md` / `specs/session-host/spec.md` / `specs/workspace-state/spec.md` / `design.md` / `tasks.md`
- 结论：**带条件通过**
- 说明：按 `AGENTS.md — OpenSpec Change Review Gate` 执行。本次为四路子代理评审汇总（A：架构分层，B：协议传输，C：工作区产品，D：规范格式）。已按评审意见修订一轮（proposal 聚合归 GUI、差分归 GUI、revision 独立、离线本地成功、MAY 改条件式 SHALL）。`apply` 仅对下列 `C1-C6` 放行，归档前必须逐条关闭并在本文件标记。

## 核对方式

不采信提案自述。行为主张用 `rg` / 读源码核对（`crates/crossh-session/src/protocol.rs client.rs serve.rs feed.rs session.rs workspace.rs`、`openspec/specs/session-host/spec.md workspace-state/spec.md`）。

| 主张 | 证据 | 结论 |
| --- | --- | --- |
| 本地回环 `127.0.0.1` + 按需拉起 | `client.rs:175` connect、`instance.rs:116` 回环占位、`client.rs` 按需拉起 | 成立 |
| 双向 `Unknown` 跳过已对称 | `protocol.rs:166,191` 折叠、`client.rs:37-60` 与 `serve.rs:137-160` 双循环、`client.rs` 旧端跳过单测 | 成立，帧级忽略可用 |
| 回放环 512 KiB + `replay_prelude + redraw_nudge` | `session.rs:REPLAY_LIMIT_BYTES`、`feed.rs:121` 前导判定、`session.rs:redraw_nudge` | 成立，复用方向对 |
| `TerminalModes` 只跟踪 `?1049` | `session.rs:59-60` ponytail 上限注释 | 成立，扩张须举证 |
| 单 daemon 单 revision + `is_dir` 可用性 | `workspace.rs:520` 单 revision、`workspace.rs:527` `is_dir`、`workspace_actor` 串行仲裁 | 成立，远端须绕行，见 F3 |
| 能力交集协商 | `handshake.rs` 取交集、未知忽略 | 成立，缺逐能力矩阵，见 F1 |

## 发现

### F1（待关闭，P0）帧表与兼容字段仍是文字承诺，无数值可实现

`proposal.md:29` 写“帧表与 `Attach.end_seq` 兼容字段由 spec 定死”，`design.md:60` 写“帧表先定死”，`tasks.md:6` 以此为验收项，但三份 spec 全文无 kind 数值、无载荷 schema、无 `end_seq` 可选增量定义。`protocol.rs` 止于 `Size=22/Unknown=255`，`AttachRequest` 只有一个 `id` 字段，迁移要客户端回传游标无载体。能力名 `remote-v1/quic-v1/screendiff-v1` 有交集原则（`design.md:43-48` 按连接拒绝/降级），但缺逐能力声明位置与旧端混跑用例。

### F2（已关闭，P0）分层冲突已收敛，不再主张服务端网格

原 `design.md` 服务端格子快照与 `architecture.md`“daemon 不做 VT 解析”直接冲突。修订后 `proposal.md:12` 改为传输层按序号丢超车帧、差分由 GUI 算、`design.md:30-32` 明确 daemon 不解析格子。方向接受，落 a 方案。

### F3（待关闭，P0）远端身份与可用性方向已定，格式版本未定

`proposal.md:10` 定身份键 `(host_id, remote_root)`、`design.md:34-35` 定远端探测代替 `is_dir` 与词法清理、`tasks.md:18` 以此验收，方向正确。但 `workspace.rs` 的 `Project` 无 remote 字段、`open_project` 按 `root` 去重、`WORKSPACE_FORMAT_VERSION` 是否 bump、旧版拒绝语义在 spec 中只写“由 spec 定义”而未定义。`tasks.md:17` 的 `remote` 新模块拆分正确，但须先落模块再加字段，否则 `workspace.rs` 超 2000 行红线。

### F4（待关闭，P0）离线写语义文本已定，执行转发顺序未定

`specs/workspace-state/spec.md` 已定布局 op 离线本地成功、pane 置休眠待重试、仅参数非法才拒绝、转发失败体现为状态不回滚布局，`proposal.md:14` 保留 `Live+session` 加降级角标。但双 GUI 同 `expected_revision` 分屏同远端 pane 时，本地 CAS 串行后远端执行顺序、远端 daemon 重启导致会话 id 全换的映射失效，在 design/tasks 中无落点。

### F5（待关闭，P1）只读通道与错误码缺枚举，有绕过风险

`proposal.md:13` 与 `design.md:37-38` 定 daemon 侧 allowlist 强制、`tasks.md:20` 以此验收，方向正确。但 allowlist 明细（仅哪几个只读命令）、拒绝码（如写不支持）、快照原因码（连接不可达/根缺失/能力缺失）与 `ssh://` 地址 grammar 在 spec 中未枚举。`Create{command}` 可跑任意命令，若实现时复用即绕过只读。

### F6（待关闭，P1）可测性文本已拆，验证命令未量化

四份 spec 的成功/失败/恢复已拆分、`session-host` 高延迟统一 `RTT>150ms`、`workspace-state` 补回执与冲突场景，`tasks.md:24-26` 已拆自动化/手动/门禁。但 `tasks.md:7,11,12,24` 的“敲键优先/流量下降/零延迟感/三档清单”缺可执行命令（如弱网模拟手段、切换 IP 手段、延迟与流量判定阈值），关闭标准主观。

## 必须关闭的条件

`apply` 前已知晓并在实现中逐条落实，归档前回写标记（带条件通过只放行下列各项）：

- **C1（F1）定死帧表与兼容字段与能力矩阵。** 给出 kind 数值分配、载荷结构、`Attach.end_seq` 可选增量与缺省语义、旧端忽略规则；补新旧混跑单测与逐能力拒绝/降级矩阵（按连接粒度，保本地可用）。
- **C2（F2/F3前半）同步架构执法与模块拆分。** `crossh-link` 进 `docs/architecture.md` crate 图与归属、`scripts/check-architecture.sh` 禁 `gpui` 列表与 lints 检查、`remote` 类型进 `workspace` 下新模块；先拆分再加字段，`workspace.rs` 不得超 2000 行。
- **C3（F3后半）定死远端身份与可用性与格式版本。** 落 `(host_id, remote_root)` 去重键、远端探测代替 `is_dir`、远端只词法清理；明确格式版本是否 bump 与旧版拒绝语义；旧端忽略远端字段后不得误判本地路径。
- **C4（F4/F5）定死执行通道与错误码。** 新增受限执行通道（不复用任意命令通道），daemon 侧 allowlist 强制；枚举稳定错误码与 `ssh://` grammar；离线布局成功与转发失败状态不回滚的顺序在实现中固定。
- **C5（F6前半）量化弱网验证。** 明确弱网模拟命令、延迟与流量判定阈值、降级角标观测方式；预测白名单与作废条件在实现中按 spec 落单测。
- **C6（F6后半）补任务验证命令。** `tasks.md:4.1/4.2/4.3` 的自动化、手动三档、质量门禁各自给出可复现命令与通过标准，不得堆主观描述。

## 条件状态

- C1 待关闭 → **未关闭。** 文本只承诺“由 spec 定死”，数值与载荷待实现落盘。
- C2 待关闭 → **部分关闭。** 文本方向已对（GUI 聚合、GUI 差分、actor 只拥有本地），执法同步与模块拆分待实现。
- C3 待关闭 → **部分关闭。** 身份键与探测方向已定，格式版本待实现定死。
- C4 待关闭 → **部分关闭。** 通道选型与 daemon 侧强制已定，allowlist 明细与错误码枚举待实现。
- C5 待关闭 → **部分关闭。** 场景已拆分且阈值统一，验证命令待实现补齐。
- C6 待关闭 → **未关闭。** 任务已拆项，命令与判定标准待实现补齐。

评审为只读评审加一轮文本修订后复核（改产物文本，未改代码）。`openspec validate remote-workspace` 通过。

## 废弃记录（2026-12-26）

- 提案**已废弃**，不再实现，也不进入归档后的主规范；C1–C6 未关闭项随废弃一并作废。
- 原因：核心场景已由已实现的 `remote-crossh`（v1 替代方案）与 v0.60.0 的「多 daemon 工作区并存」覆盖。当前实现选择「每个 daemon 一个独立工作区、同时连接、切换显示」，而非本提案的「本地布局真相 + 多 daemon pane 混排聚合」。
- 未落地且不再由本提案承载的方向（QUIC/连接迁移、弱网预测与差分、远端只读执行通道、远端项目身份与混排聚合）留待未来按需另提新提案。
- 主规范未同步本提案的任何 delta 内容。
