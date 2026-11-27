# 平台 cfg 分支的 lint 盲区（本地全绿但 CI 报错）

## 症状

本地 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 全部通过，但 CI 的 Windows / Linux job 在 Clippy 步骤报 lint 错误，典型是 `unused_imports` / `dead_code` / `needless_return`：

- `crates/crossh-session/src/serve.rs` 的 `use std::time::Instant;` 在非 macOS 分支从未被引用，CI 报 `unused_imports`。
- 修复前 `link_preview_unsupported.rs` 的 `close_link_preview` 只在 macOS 的调用点被使用，`#[cfg(not(macos))]` 分支里成了 `dead_code`（修复后该符号移入 `src/features/workspace/shell/link_preview.rs` 并无条件调用）。

修复前这些符号的调用点被 `#[cfg(windows)]` / `#[cfg(not(any(macos, windows)))]` 门控，本地 macOS clippy 永远看不到那条分支。

## 根因

- 本地只在 macOS 上编译/检查，`#[cfg(windows)]` 与 `#[cfg(not(any(macos, windows)))]` 里的代码根本不参与本地 clippy，lint 盲区由此产生。
- `-D warnings` 只由 CI 的三个 clippy 命令加上（`.github/workflows/ci.yml` 的 macOS / Windows / Linux job）；本地 pre-commit 过去既缺 `-D warnings` 之外的 `--force-warn clippy::too_many_lines`，又用 `cargo fmt --check`（漏掉 `crates/*`），与 CI 不一致，所以本地"全绿"并不等于 CI 绿。
- `cargo clippy -D warnings` 在最先失败的 crate 处就停住，后续 crate 的 lint 被 `could not compile` 掩盖，所以修完前一批才暴露后一批，同一类错误分批、跨多天才浮现，表现为"CI 长期不绿"——这不是 workflow matrix 的 fail-fast（三个平台 job 本就独立并行）。另外 Windows 的 clippy 门是后加的（commit 05752bc），潜伏警告此前只是 warning，不致命。

## 规则

- 平台分支如果只是"调用点被 cfg 门控"，而依赖本身是跨平台的，优先用 `cfg!()` 常量分支或无条件编译来消除盲区，让本地 clippy 也能覆盖。真需要 OS 专属 API 时才保留 `#[cfg]`。
- 不要用 `#[allow(dead_code)]` / `#[allow(unused_imports)]` 掩盖：那只会把错误藏到本地，CI 仍会用 `-D warnings` 把它翻出来（或反之掩盖真实问题）。
- 提交前在本地运行与 CI **完全一致**的 fmt / clippy 命令（见下），不要自己发明参数。
- 改了平台 cfg 分支时，逐一确认 import / 字段 / 私有方法不是"只在某平台使用"。

## 验证方法

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings --force-warn clippy::too_many_lines
```

若某符号只在单平台使用，用 `rg` 检查它的调用点是否落在互斥的 cfg 分支里：例如 `rg 'Instant' crates/crossh-session/src/serve.rs`、`rg 'close_link_preview'`，确认调用点没有被 `#[cfg(windows)]` / `#[cfg(not(macos))]` 之类门控。条件允许时再跑对应平台的 `cargo clippy --target <triple>`（Linux/Windows 由 CI 兜底）。

## 搜索关键词

`cfg(windows)`, `cfg(not(unix))`, `unused_imports`, `dead_code`, `needless_return`, `CI 专属 lint`, `平台盲区`, `-D warnings`, `cfg!()`
