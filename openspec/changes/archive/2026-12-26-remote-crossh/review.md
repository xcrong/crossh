# Review: remote-crossh

- 评审日期：2026-12-25
- 评审对象：`proposal.md` / `specs/remote-crossh/spec.md` / `design.md` / `tasks.md` / `.openspec.yaml` 以及对应实现（含 `website/worker` 配对码服务、`crates/crossh-session` 配对客户端、CLI/设置页与共享 `LineInput`）
- 结论：**通过**
- 核对方式：`rg` / `nl` 源码逐条核对（本机无 ast-grep，`/usr/bin/sg` 为 newgrp 而非 ast-grep，按 `AGENTS.md` 允许回退）；运行 `cargo fmt --all -- --check`、`cargo clippy -p crossh-session -p crossh --all-targets -- -D warnings`、`cargo test -p crossh-session`、`cargo test -p crossh --bin crossh`（99 passed）、`scripts/check-architecture.sh`、`openspec validate remote-crossh`、`website` 的 `npm test`（12 passed）与 `npm run build`，并在本地 `cf dev` 冒烟验证创建/一次性兑换/大请求体 400。

## 行为主张核对

| 主张 | 证据 | 结论 |
| --- | --- | --- |
| 配对串语法、TLS 指纹固定、256-bit 令牌与回环隔离 | `crates/crossh-session/src/remote.rs`、`pairing_service.rs:32-90`；`remote_lan` 集成测试 | 成立 |
| 配对串不是唯一入口，临时配对码是 3 分钟一次性第二入口 | `spec.md:37-125`；`website/worker/validation.ts` TTL/格式校验；`crates/crossh-session/src/pairing_service.rs:180-260` JSON 契约 | 成立 |
| 服务端暂存含令牌配对串且到期/兑换清理 | `website/worker/pairing.ts:156-160` `alarm()` 清理过期行，`:232-238` `DELETE ... RETURNING` 原子一次性兑换；`website/worker/limits.ts` | 成立 |
| 信任边界披露与不上传令牌的替代路径 | `locales/zh-CN.yml:62,72`、`locales/en.yml:62,72` 设置页提示；`src/features/settings/remote.rs` 渲染与 `src/app/session.rs` CLI 提示；`README.md`、`website/README.md` | 成立 |
| 限流与防爆破 | `website/worker/limits.ts:1-12,44-68`：按来源创建 5/min、全局创建 30/min、活跃码 64、来源兑换 10/min、来源失败 5/min、全局失败 60/min 且需 12 独立来源、IPv6 `/64` 聚合；`pairing.ts` SQLite `rate_limits` 持久化 | 成立（见下方 P1-1 关闭） |
| 匿名稳定设备 ID | `crates/crossh-session/src/pairing_service.rs:95-190` 原子临时文件+硬链接抢占、损坏文件告警重建、清理锁；`:32-90` 校验；单测覆盖稳定性/损坏/并发 | 成立 |
| Worker 输入与请求体边界 | `website/worker/api.ts:32-76` 流式累计 ≤1 KiB，不信任 `Content-Length`；`validation.ts` URI/码/设备 ID 校验；`api.test.ts` 无 Content-Length 流式超限用例 | 成立 |
| 客户端发布构建传输边界 | `crates/crossh-session/src/pairing_service.rs:278-335` 发布构建只接受 https、host 字符/端口校验、IPv6 host 去括号连接；`:431-470` `checked_add` 防 chunk 溢出；集成测试覆盖 400/404/429/503/非法 URI 响应 | 成立 |
| 预览与生产 DO 隔离 | `website/worker/api.ts:78-82` 生产 `crossh.xcrong.me` 用 `global`，其他 hostname 用 `preview:<hostname>`；`api.test.ts` 预览 host 用例 | 成立 |
| GUI 交互与函数规模 | `src/features/settings/remote.rs` 拆出 `render_lan_host_actions`（54 行）/`render_lan_code_row`（35 行），过期定时清理、复制过期提示、`lan_busy` 互斥、Enter 提交；`crates/crossh-ui-component/src/line_input.rs` 复用输入样板 | 成立 |
| CLI 语义与错误反馈 | `src/app/session.rs:294-340` 保留子命令错误前缀、`add-code` 前置 4 位校验返回 2、`pairing_service.rs:45-55` 新增 `InvalidRequest` 区分服务 400；保存失败先于清空输入/切换工作区 | 成立 |

## 发现与关闭情况

### P1-1（已关闭）4 位码限流/防暴力破解设计

- 原问题：内存限流可被 DO 驱逐重置、旧 IP 键不回收；全局失败阈值 60 可在查码前锁死所有兑换；创建无全局/活跃码上限；单码 3 分钟可猜次数偏高。
- 关闭证据：
  - 限流计数写入 DO SQLite `rate_limits`，`pruneRateLimits`/`alarm` 清理；IPv6 按 `/64` 聚合（`limits.ts:44-58`）。
  - 创建端有按来源 5/min、全局 30/min、活跃码上限 64（`limits.ts:2-4`；`pairing.ts:163-210`）。
  - 兑换端按来源总请求 10/min 与失败 5/min 分开；全局失败熔断要求 ≥60 次且 ≥12 个独立来源（`limits.ts:6-11,60-68`；`pairing.ts:213-226`），避免少数来源直接占满失败计数。
  - 4 位码 + 180 秒 TTL 的固有限制已通过活跃码上限与一次性兑换压住；`README.md` / `website/README.md` 说明取舍。

### P1-2（已关闭）含令牌配对串上传的信任边界与规范冲突

- 原问题：设置页/README 未披露服务端暂存含令牌配对串；过期码惰性删除导致令牌长期滞留；`remote-crossh` 规范仍称配对串是唯一入口。
- 关闭证据：
  - `spec.md` 调整为“配对串是远程信任的基础载体”，新增“临时配对码是短时第二信任入口”及兑换/过期清理/披露/统计/限流场景（`spec.md:37-125`）。
  - DO `alarm()` 在最早到期时间清理 `codes` 与限流记录，兑换即时删除（`pairing.ts:156-160,229-238`）。
  - 设置页中英文提示、CLI `remote code` 成功路径提示、`README.md` 与 `website/README.md` 均明确告知含令牌配对串上传暂存及持有码等同命令执行权限，并给出局域网配对串直连替代方式（`locales/*.yml:62,72,75`；`src/app/session.rs:276-287`）。
  - `proposal.md` / `design.md` / `tasks.md` 已同步配对服务范围、决策、风险与交付项。

### P2（全部关闭）

- P2-1 限流持久化与 IPv6 聚合：见 `limits.ts`、`pairing.ts`；`limits.test.ts` 覆盖聚合与熔断阈值。
- P2-2 孤儿码：`pairing.ts:191-200` 将插入码与 `recordCreate` 放入同一 `transactionSync`，仅主键冲突重试，非唯一错误上抛并回滚。
- P2-3 请求体上限：`api.ts:32-76` 流式计数拒绝超限；`api.test.ts` 覆盖无 `Content-Length` 流式超限。
- P2-4 `decode_chunked` 溢出：`pairing_service.rs:431-470` 使用 `checked_add` 并校验长度；单测覆盖 `ffffffffffffffff`。
- P2-5 发布构建 `http://` 与 host 注入：`pairing_service.rs:278-335` 仅 https + 字符/端口校验，调试仅回环 http；单测覆盖。
- P2-6 过期码 UI/复制提示/`lan_busy`：`remote.rs:410-480` 定时清理并 `notify`、复制过期提示、生成按钮互斥；`select_section` 复用 `refresh_lan_state`。
- P2-7 函数过长：`remote.rs` 拆分为 43/54/35 行 helper；`LineInput` 内函数均 <100 行。
- P2-8 输入样板重复与 Enter：新增 `crates/crossh-ui-component/src/line_input.rs` 共用单行输入实体，`PairingCodeInput` 已删除，链接预览与设置页复用；Enter 提交、IME marked text 不再被归一化清空。
- P2-9 原子性与设备 ID 并发：`pairing.ts:229-238` 单条 `DELETE ... RETURNING`；`pairing_service.rs:95-190` 临时文件+硬链接原子抢占、并发清理锁、损坏文件 warn 重建；新增并发/损坏单测。
- P2-10 测试缺口与预览隔离：Worker 新增 `limits.test.ts` / `api.test.ts` / `validation.test.ts` 共 12 用例；`preview:<hostname>` 隔离；Rust 集成测试覆盖 400/404/429/503/非法 URI 响应；本机 `cf dev` 冒烟验证创建/兑换/二次兑换 404/流式大 body 400。
- P2-11 CLI 细节：错误前缀按子命令区分、`add-code` 非法码退出码 2、服务 400 解析 `InvalidRequest`、兑换先保存成功再清输入/切换远端（`src/app/session.rs`、`src/features/settings/remote.rs:510-535`）。

## 规范质量核对

- 规范以可观察行为表述，新增场景覆盖生成/一次性兑换/过期自动清理/披露/匿名统计/服务不可用/状态不泄露；proposal/design/spec/tasks 各司其职，未复述实现步骤。
- `openspec validate remote-crossh` 通过。
- 架构检查通过：`crates/crossh-session`、`crossh-core` 等逻辑层无 `gpui` 导入；`crossh-ui-component` 仅依赖 `crossh-core` 纯逻辑模块，无反向依赖。

## 必须关闭的条件

无。可进入后续提交与部署；`tasks.md` 5.2 的跨平台手动验收经用户确认标记完成（2026-12-26），本变更全部任务完成，可归档。
