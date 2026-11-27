//! 真实 PTY 会话：`portable_pty` 子进程 + 阻塞读线程 + 广播。
//!
//! - 不用 `alacritty_terminal::tty::new`：它把 master fd 设成非阻塞并与
//!   `EventLoop` + poller 绑定（`tty/unix.rs:339`），脱离那条路径用要重写
//!   poller 循环；`portable_pty` 是阻塞读写，无事件循环耦合（D11）。
//! - 读线程把原始字节**直写**共享 `FeedState`（环 + 扫描，不丢）；
//!   广播只给实时客户端做带序号的尽力投递，消费慢会 lag（D9 可接受）。

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use tokio::sync::broadcast;

use crate::feed::FeedState;
use crate::session::{Query, foreground_command_running};
use crate::workspace::TermSize;
use crossh_core::terminal::{LocalShellEnvironment, insert_zed_terminal_env};

/// 脱离期代答字节：把攒下查询转成固定深色应答（3.3）。
/// - 空输入回空，不悬挂；调用方在无订阅时直接写回 PTY，有订阅留给客户端。
/// - 浅色偏差后续真实查询纠正：本次只答固定深色，不记状态。
pub fn detached_replies(queries: &[Query]) -> Vec<u8> {
    let mut out = Vec::new();
    for q in queries {
        out.extend_from_slice(q.reply_bytes());
    }
    out
}

/// 实时输出块：该块末尾在会话总字节流中的偏移 + 原始字节。
///
/// 推送与序号在 `FeedState` 锁内先后发生，广播保序；
/// 接入流程"先订阅、再快照、再过滤序号"做到不丢不重。
pub type OutputChunk = (u64, Vec<u8>);

/// 建会话参数。
pub struct SpawnOptions {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub cols: u16,
    pub rows: u16,
    pub env: Vec<(String, String)>,
    /// 会话基线环境（调用方快照；`env` 的集成/标识变量覆盖其上）。
    pub base_env: HashMap<String, String>,
    /// 交互 shell 集成脚本的守卫（拥有 rcfile 临时目录，`None` = 非集成 shell）。
    /// 随会话持有，`Drop` 时删除临时文件。
    pub shell_env: Option<LocalShellEnvironment>,
}

impl SpawnOptions {
    /// 交互式 shell 会话：按给定程序装配 `LocalShellEnvironment`（bash/zsh/fish
    /// 写 `--rcfile`/`ZDOTDIR` 集成脚本，不支持的 shell 降级为裸启动），
    /// 并注入终端标识环境变量（D11：不装集成等于什么都没做）。
    pub fn interactive_shell(
        program: &str,
        cwd: Option<PathBuf>,
        cols: u16,
        rows: u16,
        base_env: HashMap<String, String>,
    ) -> std::io::Result<Self> {
        let shell_env =
            LocalShellEnvironment::create_with_env(program, &base_env).map_err(io_err)?;
        let (program, args, mut env): (String, Vec<String>, HashMap<String, String>) =
            match &shell_env {
                Some(env) => (
                    env.program().to_string(),
                    env.args().to_vec(),
                    env.env().iter().cloned().collect(),
                ),
                None => (program.to_string(), Vec::new(), HashMap::new()),
            };
        if !env.contains_key("TERM") {
            env.insert("TERM".to_string(), "xterm-256color".to_string());
        }
        insert_zed_terminal_env(&mut env, &env!("CARGO_PKG_VERSION"));
        Ok(Self {
            program,
            args,
            cwd,
            cols,
            rows,
            env: env.into_iter().collect(),
            base_env,
            shell_env,
        })
    }

    /// 一次性命令：直接执行 `argv[0]` + 参数，不装配交互 shell 集成脚本。
    /// 仍继承调用方环境并注入终端标识变量。
    pub fn raw(
        argv: &[String],
        cwd: Option<PathBuf>,
        cols: u16,
        rows: u16,
        base_env: HashMap<String, String>,
    ) -> std::io::Result<Self> {
        let program = argv
            .first()
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty command")
            })?;
        let mut env: HashMap<String, String> = HashMap::new();
        if !base_env.contains_key("TERM") {
            env.insert("TERM".to_string(), "xterm-256color".to_string());
        }
        insert_zed_terminal_env(&mut env, &env!("CARGO_PKG_VERSION"));
        Ok(Self {
            program,
            args: argv[1..].to_vec(),
            cwd,
            cols,
            rows,
            env: env.into_iter().collect(),
            base_env,
            shell_env: None,
        })
    }
}

/// ConPTY 启动握手：`portable_pty` 用 `PSEUDOCONSOLE_INHERIT_CURSOR` 建伪终端，
/// ConPTY 会先发 DSR 6（`ESC[6n`）询问终端光标位置，收到回报前不启动子进程。
/// GUI 终端（alacritty）会应答，无头的 `crossh run` 不会，所以由 daemon 代答
/// 一次，并把这条查询从输出流里吞掉：避免接入 GUI 时终端再答一次。
///
/// 只处理开头这一条查询；一旦出现其他输出，后续 DSR 属于应用自己的终端交互，
/// 必须原样交给客户端。
#[cfg(windows)]
struct StartupCursorProbe {
    matched: usize,
    done: bool,
}

#[cfg(windows)]
impl StartupCursorProbe {
    const PATTERN: &'static [u8] = b"\x1b[6n";
    const REPLY: &'static [u8] = b"\x1b[1;1R";

    fn new() -> Self {
        Self {
            matched: 0,
            done: false,
        }
    }

    /// 返回应进入回放/广播的字节；命中启动查询时通过 `reply` 回写光标位置。
    fn filter<F: FnMut(&[u8])>(&mut self, bytes: &[u8], mut reply: F) -> Vec<u8> {
        if self.done {
            return bytes.to_vec();
        }
        let mut out = Vec::with_capacity(bytes.len());
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == Self::PATTERN[self.matched] {
                self.matched += 1;
                if self.matched == Self::PATTERN.len() {
                    reply(Self::REPLY);
                    self.done = true;
                    out.extend_from_slice(&bytes[i + 1..]);
                    return out;
                }
            } else {
                out.extend_from_slice(&Self::PATTERN[..self.matched]);
                self.matched = 0;
                out.push(byte);
                self.done = true;
                out.extend_from_slice(&bytes[i + 1..]);
                return out;
            }
        }
        out
    }
}

/// 非 Windows 没有 ConPTY 启动握手：输出原样透传。
#[cfg(not(windows))]
struct StartupCursorProbe;

#[cfg(not(windows))]
impl StartupCursorProbe {
    fn new() -> Self {
        Self
    }

    fn filter<F: FnMut(&[u8])>(&mut self, bytes: &[u8], _reply: F) -> Vec<u8> {
        bytes.to_vec()
    }
}

/// 运行中的 PTY 会话。`Drop` 时杀子进程并回收读线程。
///
/// 字节归属：读线程把原始输出**直写**共享回放环（不丢）；广播只给实时
/// 客户端做尽力投递，消费慢的客户端会 lag（这是可接受的，见 D9）。
pub struct ChildSession {
    pub output_tx: broadcast::Sender<OutputChunk>,
    pub feed: Arc<Mutex<FeedState>>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    reader: Option<thread::JoinHandle<()>>,
    /// PTY 主端：`Arc` 共享给 nudge 线程（临时尺寸只动这里，不碰环与客户端）。
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    /// 读线程要回写 ConPTY 启动查询，写入端必须共享。
    writer: Option<Arc<Mutex<Box<dyn Write + Send>>>>,
    /// 建会话时子进程 pid：`tcgetpgrp` 探针对照用（Windows 无探针恒 `None`）。
    shell_pid: Option<u32>,
    /// 交互 shell 集成脚本守卫（见 `SpawnOptions::shell_env`）。
    _shell_env: Option<LocalShellEnvironment>,
}

/// 前台进程组 id：Unix 问 `MasterPty`，其它平台无此 OS API 恒 `None`。
#[cfg(unix)]
fn master_foreground_pgid(master: &Mutex<Option<Box<dyn MasterPty + Send>>>) -> Option<i32> {
    master
        .lock()
        .ok()
        .and_then(|m| m.as_ref().and_then(|m| m.process_group_leader()))
}

#[cfg(not(unix))]
fn master_foreground_pgid(_master: &Mutex<Option<Box<dyn MasterPty + Send>>>) -> Option<i32> {
    None
}

impl ChildSession {
    pub fn spawn(id: &str, opt: SpawnOptions) -> std::io::Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: opt.rows,
                cols: opt.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io_err)?;
        let mut cmd = CommandBuilder::new(&opt.program);
        cmd.args(&opt.args);
        if let Some(cwd) = &opt.cwd {
            cmd.cwd(cwd);
        }
        // 基线先清零再装调用方快照：daemon 自身冻结的环境不得泄漏进会话。
        cmd.env_clear();
        for (k, v) in &opt.base_env {
            cmd.env(k, v);
        }
        for (k, v) in &opt.env {
            cmd.env(k, v);
        }
        let master = pair.master;
        let mut reader = master.try_clone_reader().map_err(io_err)?;
        let writer = Arc::new(Mutex::new(master.take_writer().map_err(io_err)?));
        let child = pair.slave.spawn_command(cmd).map_err(io_err)?;
        let shell_pid = child.process_id();
        let master = Arc::new(Mutex::new(Some(master)));
        drop(pair.slave);

        let (output_tx, _) = broadcast::channel::<OutputChunk>(1024);
        let tx = output_tx.clone();
        let feed = Arc::new(Mutex::new(FeedState::new()));
        // 建会话几何即环尾：空尾就地记尺寸，不产生分段（nudge 恢复读它）。
        if let Ok(mut f) = feed.lock() {
            f.resize(TermSize {
                cols: opt.cols,
                rows: opt.rows,
            });
        }
        let feed_in = feed.clone();
        let writer_in = writer.clone();
        let owned_id = id.to_string();
        let reader_handle = thread::Builder::new()
            .name(format!("pty-read-{owned_id}"))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                let mut probe = StartupCursorProbe::new();
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            // ConPTY 启动握手由 daemon 代答；查询本身不进回放。
                            let chunk = probe.filter(&buf[..n], |reply| {
                                if let Ok(mut w) = writer_in.lock() {
                                    let _ = w.write_all(reply);
                                }
                            });
                            if chunk.is_empty() {
                                continue;
                            }
                            let (seq, queries) = match feed_in.lock() {
                                Ok(mut f) => {
                                    f.push(&chunk);
                                    let q = f.take_queries();
                                    let s = f.seq();
                                    (s, q)
                                }
                                Err(_) => break,
                            };
                            // 脱离期代答：无订阅时直接写回 PTY，不悬挂；
                            // 有订阅留给客户端应答，此处只取走防堆积。
                            if !queries.is_empty() && tx.receiver_count() == 0 {
                                let reply = detached_replies(&queries);
                                if let Ok(mut w) = writer_in.lock() {
                                    let _ = w.write_all(&reply);
                                }
                            }
                            // 实时广播尽力而为：无订阅/消费慢都不影响回放环。
                            let _ = tx.send((seq, chunk));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(io_err)?;

        Ok(Self {
            output_tx,
            feed,
            child: Some(child),
            reader: Some(reader_handle),
            master,
            writer: Some(writer),
            shell_pid,
            _shell_env: opt.shell_env,
        })
    }

    /// 向 PTY 写输入（controller 门控由调用方做，这里只写字节）。
    pub fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pty closed"))?;
        let mut writer = writer
            .lock()
            .map_err(|_| std::io::Error::other("pty writer poisoned"))?;
        writer.write_all(bytes)
    }

    /// 缩放 PTY（尺寸权威在服务端，见 D8）。
    pub fn resize(&mut self, cols: u16, rows: u16) -> std::io::Result<()> {
        let guard = self
            .master
            .lock()
            .map_err(|_| std::io::Error::other("pty master poisoned"))?;
        guard
            .as_ref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pty closed"))?
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io_err)
    }

    /// nudge 专用写盘：只动 PTY 主端，不碰环与客户端（调用方保证 Windows 不调）。
    pub fn nudge_resizer(&self) -> impl Fn(TermSize) + Send + 'static {
        let master = Arc::clone(&self.master);
        move |size: TermSize| {
            if let Ok(guard) = master.lock()
                && let Some(m) = guard.as_ref()
            {
                let _ = m.resize(PtySize {
                    rows: size.rows,
                    cols: size.cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
        }
    }

    /// 前台是否有 shell 之外的程序：Unix 问内核，其它平台恒 false 只回放。
    pub fn foreground_program(&self) -> bool {
        let fg = master_foreground_pgid(&self.master);
        foreground_command_running(fg, self.shell_pid)
    }

    /// 非阻塞收割退出码（未退出返回 `None`；句柄已移交返回 `None`）。
    pub fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        match child.try_wait().map_err(io_err)? {
            Some(status) => Ok(Some(status.exit_code() as i32)),
            None => Ok(None),
        }
    }

    /// 发信号终止子进程（不回收）。退出码由持有句柄者的 `try_wait`/`wait` 收割。
    pub fn kill(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
    }

    /// 阻塞等到退出，返回退出码。
    pub fn wait(&mut self) -> std::io::Result<i32> {
        let Some(mut child) = self.child.take() else {
            return Ok(-1);
        };
        let status = child.wait().map_err(io_err)?;
        Ok(status.exit_code() as i32)
    }

    /// 等读线程把剩余输出吐完（子进程退出后调用）。
    pub fn join_reader(&mut self) {
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ChildSession {
    fn drop(&mut self) {
        let mut child = self.child.take();
        let reader = self.reader.take();
        if let Some(child) = child.as_mut() {
            let _ = child.kill();
        }
        // 先关 master/writer，让阻塞的 read 感知到 EOF 再 join，避免悬挂。
        self.writer.take();
        if let Ok(mut m) = self.master.lock() {
            m.take();
        }
        // ponytail: 后台线程无 runtime 依赖，Drop 不限在 tokio 里，无需 send 到 blocking pool；上限是每次 drop 起一个短命线程，升级路径为 Handle::try_current() 分流到 spawn_blocking。
        thread::spawn(move || {
            if let Some(mut child) = child {
                let _ = child.wait();
            }
            if let Some(h) = reader {
                let _ = h.join();
            }
        });
    }
}

fn io_err(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh_opts(cmd: &str) -> SpawnOptions {
        SpawnOptions {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), cmd.to_string()],
            cwd: None,
            cols: 80,
            rows: 24,
            env: vec![("TERM".to_string(), "xterm-256color".to_string())],
            base_env: HashMap::new(),
            shell_env: None,
        }
    }

    /// 收集会话从启动到退出的全部输出（读线程直写 feed，测试读快照）。
    fn run_to_exit(id: &str, opt: SpawnOptions) -> (i32, u64, Vec<u8>) {
        let mut sess = ChildSession::spawn(id, opt).expect("spawn pty");
        // 轮询退出（测试用，不追求优雅）。
        let code = loop {
            if let Some(code) = sess.try_wait().expect("try_wait") {
                break code;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        sess.join_reader();
        let (total, out) = sess.feed.lock().expect("feed").snapshot();
        (code, total, out)
    }

    #[test]
    fn real_pty_output_enters_ring() {
        let (code, _total, out) = run_to_exit("spawn-smoke", sh_opts("printf hello-pty"));
        assert_eq!(code, 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("hello-pty"), "got {text:?}");
    }

    #[test]
    fn caller_env_replaces_daemon_env() {
        // 复现：Finder 拉起的 daemon（PATH=/usr/bin:/bin:…）污染所有会话；
        // 基线必须是调用方快照，daemon 自身环境不得泄漏。
        let mut base = HashMap::new();
        base.insert("CROSSH_ENV_PROBE".to_string(), "probe-ok".to_string());
        base.insert("PATH".to_string(), "/probe-bin".to_string());
        let mut opt = sh_opts(
            "echo \"probe=$CROSSH_ENV_PROBE\"; echo \"path=$PATH\"; echo \"cargo=$CARGO_MANIFEST_DIR\"",
        );
        opt.base_env = base;
        let (code, _total, out) = run_to_exit("spawn-env", opt);
        assert_eq!(code, 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("probe=probe-ok"), "got {text:?}");
        assert!(text.contains("path=/probe-bin"), "got {text:?}");
        // cargo test 必然带 CARGO_*：出现即基线替换失败。
        assert!(!text.contains("cargo=/"), "daemon env leaked: {text:?}");
    }

    #[test]
    fn ring_truncation_keeps_tail_only() {
        // 1 MiB 输出 + 收尾停顿 → 环稳定保留最近 512 KiB。
        // 停顿让读线程在 PTY 关闭前排空，避免 CI 抖动造成尾部丢失。
        let (code, total, out) = run_to_exit(
            "spawn-truncate",
            sh_opts("head -c 1048576 /dev/zero; sleep 0.2"),
        );
        assert_eq!(code, 0);
        assert!(
            total >= crate::session::REPLAY_LIMIT_BYTES as u64,
            "expected more than the replay limit, got {total}"
        );
        assert_eq!(out.len(), crate::session::REPLAY_LIMIT_BYTES);
        assert!(out.iter().all(|&b| b == 0));
    }

    #[test]
    fn exit_code_propagates() {
        let (code, _total, _) = run_to_exit("spawn-exit3", sh_opts("exit 3"));
        assert_eq!(code, 3);
    }

    #[test]
    fn interactive_shell_installs_markers() {
        // 交互 shell 必须装上集成脚本：输出里出现 `crossh-command=` 标记（2.3）。
        let shell = ["/bin/bash", "/bin/zsh", "/bin/sh"]
            .into_iter()
            .find_map(|p| {
                SpawnOptions::interactive_shell(p, None, 80, 24, std::env::vars().collect()).ok()
            })
            .filter(|o| o.shell_env.is_some())
            .expect("an integrated shell");
        assert!(
            shell.env.iter().any(|(k, _)| k == "TERM_PROGRAM"),
            "insert_zed_terminal_env applied"
        );
        let mut sess = ChildSession::spawn("spawn-interactive", shell).expect("spawn pty");
        // 进一次输入让 shell 跑一次 prompt 命令（`true` 无输出，只触发标记）。
        sess.write_all(b"true\n").expect("write");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let found = loop {
            {
                let feed = sess.feed.lock().expect("feed");
                let (_, out) = feed.snapshot();
                if out.windows(15).any(|w| w == b"crossh-command=") {
                    break true;
                }
            }
            if std::time::Instant::now() > deadline {
                break false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        sess.write_all(b"exit\n").expect("exit");
        let _ = sess.wait();
        sess.join_reader();
        assert!(found, "integration markers never appeared");
    }
}

/// 脱离期代答纯逻辑：跨平台可测（不依赖 PTY），验证不 hang 与固定深色。
#[cfg(test)]
mod detached_tests {
    use super::*;
    use crate::session::{DA_REPLY, DARK_THEME_REPLY};

    #[test]
    fn detached_replies_are_fixed_dark_and_never_block() {
        // 空输入回空，不悬挂。
        assert!(detached_replies(&[]).is_empty());
        // DA 回 `VT102`，主题回深色。
        assert_eq!(
            detached_replies(&[Query::DeviceAttributes]),
            DA_REPLY.to_vec()
        );
        assert_eq!(
            detached_replies(&[Query::ColorScheme]),
            DARK_THEME_REPLY.to_vec()
        );
        // 多查询一次写回，不分次 hang。
        let both = detached_replies(&[Query::DeviceAttributes, Query::ColorScheme]);
        let mut expect = DA_REPLY.to_vec();
        expect.extend_from_slice(DARK_THEME_REPLY);
        assert_eq!(both, expect);
    }

    #[test]
    fn detached_then_later_query_still_correctable() {
        // 代答后取空，浅色偏差由后续真实查询纠正（新查询仍能识别）。
        let mut feed = FeedState::new();
        feed.push(b"\x1b[c");
        let q = feed.take_queries();
        assert_eq!(detached_replies(&q), DA_REPLY.to_vec());
        assert!(feed.take_queries().is_empty());
        feed.push(b"\x1b[?996n");
        assert_eq!(feed.take_queries(), vec![Query::ColorScheme]);
    }
}

/// Windows 专属：ConPTY 下一次性命令的退出检测。
///
/// `cmd /C` 退出后 ConPTY 的输出管不一定立即 EOF，退出码必须能从进程句柄
/// 独立观察到；这个测试把“会话层收不到退出”与“daemon 转发丢了退出”区分开。
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn one_shot_cmd_exits_without_closing_pty() {
        let program = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        let opt = SpawnOptions::raw(
            &[program, "/C".to_string(), "echo hi-one-shot".to_string()],
            None,
            80,
            24,
            std::env::vars().collect(),
        )
        .expect("raw options");
        let mut sess = ChildSession::spawn("win-one-shot", opt).expect("spawn pty");
        let deadline = Instant::now() + Duration::from_secs(10);
        let code = loop {
            if let Some(code) = sess.try_wait().expect("try_wait") {
                break Some(code);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(100));
        let (_, out) = sess.feed.lock().expect("feed").snapshot();
        assert_eq!(
            code,
            Some(0),
            "ConPTY one-shot never reported exit; output: {:?}",
            String::from_utf8_lossy(&out)
        );
    }
}
