# Tasks

## 1. 协议与记录树（crossh-core）

- [x] 1.1 扩展 `parse_program_status` 支持 `kind/title`、非法 `id` 整条丢弃、未知 `kind` 视为缺失、`title` 解码后 192 字节上限，验证 `cargo test -p crossh-core terminal::program_status` 通过
- [x] 1.2 新增 `RecordStore`（根 + `id` 树、`clear` 子树语义、`app` 继承、聚合优先级、8 层/128 总长/单 pane 上限 LRU），单测覆盖多记录/子树清除/继承/越界，验证同上命令通过
- [x] 1.3 迁移 `StatusUpdate`/`ProgramStatus` 形状（`id/kind/title`、`Clear{id}`）并更新三处调用方 `terminal.rs:1920`、`feed.rs:62`（含 `pty_tap`）、`view.rs:1007`，验证 `cargo test -p crossh-terminal program_status` 与 `rg StatusUpdate` 无遗漏分支通过

## 2. 扫描与 daemon 链路

- [x] 2.1 `FeedState` 持每 pane `RecordStore` 并改 `store.apply` 折叠，`Query` 仍忽略，重放含 OSC 7 + 7501 多记录字节断言 cwd 与聚合同时更新，验证 `cargo test -p crossh-session feed` 通过
- [x] 2.2 `workspace.rs:542-575 snapshot()` 装配 `program_status + has_unread`，`serde(default)` 兼容旧快照，仅运行时变化回执 `Applied` 且 revision 不变，验证 `cargo test -p crossh-session workspace` 快照单测通过
- [x] 2.3 扩展 `workspace_actor.rs:902-943 runtime_fields_equal/node_equal` 与 `projection.rs:114-174 merge_snapshot` 同 revision 覆盖两字段，验证 `cargo test -p crossh workspace::projection` 合并单测通过
- [x] 2.4 `?` 探测回写 `FEATURE_DETECTION_REPLY` 通道补齐（含 display-only 不 panic），验证重放 `?\` 往返无状态变化的定向单测通过

## 3. Tab 最小可见性

- [x] 3.1 `status.rs` 补 `app:state` 文案/i18n 增量 key、点色保持、`working` 转圈/`blocked` 待处理/`error` 三角/`done` 对勾映射，验证对应单测与中英双语断言通过
- [x] 3.2 `tab_strip.rs` label 改为标题 + `app:state p%`（缺 `app`/无状态回退老路径，25 列截断含 CJK），tooltip/hover 卡显示全量字段，验证定向 `cargo test -p crossh workspace` 单测通过
- [x] 3.3 同步 `docs/terminal-compatibility.md:58-65`（删 MVP 裁剪声明）与 `:96`（删 9;4 gap）及 release notes 新版本条目，验证 `rg "9;4.*not implemented" docs` 为空且文档示例可手跑

## 4. Inbox 与通知

- [x] 4.1 新增 Inbox 聚合视图（`blocked>working/done/error` 排序、后台未读点），验证打开/聚合排序行为单测通过
- [x] 4.2 新增纯函数 `should_notify`/`throttle_key` 单测（新 `blocked/done/error` 首达发、`working/progress/idle` 不发、5s 同 `pane+id` 合并、tag 格式 `program-status:{pane}:{id}`），验证定向单测通过
- [ ] 4.3 原生通知窗口级 focus 静默 + 点击复用 `reveal_pane` 跳转，验证手动步骤通过（后台上报→前台获焦不弹→后台失焦弹一条→点击落到对应 tab）
- [x] 4.4 新增 `WorkspaceOp::AcknowledgeProgramStatus` 回写（全局已读、revision-neutral），切 tab 自动确认 `done/error`，验证切 tab 确认单测通过
- [ ] 4.5 Inbox 按需拉全量 `ProgramRecordsGet/ProgramRecords`（版本号即快照 revision，落后标 `stale` 可刷新），验证双 GUI 手动标准通过（A 切 tab 确认→B 未读点同步清除；旧 revision 拉取标 `stale`）

## 5. 联动与降级

- [x] 5.1 `OSC 133` 提示符清 `working/blocked` 不清 `done/error`（信号为 daemon 侧裸 `133;A/B` 上升沿，标题通道 `crossh-command-status=` 不触发，无集成 pane 不误清），验证提示符前后状态单测通过
- [x] 5.2 `OSC 9;4` 扫描器扩展（`OscNum` 分支）与低优先映射（`1/3→working`、`2→error`、`0→只清 9;4 影子，7501 优先只补 `progress` 且来源标记区分），验证三个单测通过（9;4 单发有圈／7501 到达接管／共存只补进度且 `0` 不碰 7501 树）
- [ ] 5.3 全链路手动验证：`printf` 三段（working+progress / blocked+msg / done）分别检查 tab/Inbox/通知/确认，验证录屏或截图留证

## 6. 集成门禁

- [x] 6.1 跑定向测试 `cargo test -p crossh-core -p crossh-session -p crossh-terminal` 全绿，验证无全 workspace 重跑
- [x] 6.2 跑 `cargo fmt --all -- --check` 与 `scripts/check-architecture.sh` 通过（含单文件 ≤2000 行、无逻辑层 `gpui` 引用），验证双语测试绿

## Workflow follow-up

- 评审通过后归档（`review.md` 通过/带条件通过且必改项关闭）。
- 同步 `docs/release-notes/` 新版本说明。
