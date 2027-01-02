//! 远端 Git / 笔记真实 daemon 集成测试：LAN TLS、能力门控、读写、恢复与断线重连。
//!
//! 使用临时 `CROSSH_CONFIG_DIR` / `CROSSH_CACHE_DIR` 与临时 Git 仓库、临时笔记库，
//! 不触碰用户真实数据；daemon 以真实二进制启动并监听 LAN TLS 端点。

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossh_core::git::{ChangeStatus, FileChange};
use crossh_note::{MAX_CONTENT_BYTES, NoteStore};
use crossh_session::data::{DataClient, DataTarget, GitBackend, NoteBackend};
use crossh_session::data_protocol::{
    DataReplyChunk, GitOperation, GitRequest, GitRequestOp, NoteRequest, NoteRequestOp,
};
use crossh_session::handshake::{
    ErrorPayload, HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities,
};
#[cfg(unix)]
use crossh_session::protocol::{
    AttachedReply, CloseRequest, CreateRequest, CreatedReply, ExitedNotice, ListReply,
    decode_output,
};
use crossh_session::protocol::{MAX_FRAME, MessageKind, decode_frame, encode_frame};
use crossh_session::remote::{self, DaemonCredentials, RemoteBinding};
#[cfg(unix)]
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct CaptureLogger(Arc<Mutex<Vec<String>>>);

impl log::Log for CaptureLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        if let Ok(mut logs) = self.0.lock() {
            logs.push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(tag: &str) -> Self {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "crossh-remote-data-{tag}-{}-{suffix}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Daemon {
    cache: PathBuf,
    cred: DaemonCredentials,
    child: Option<Child>,
}

impl Daemon {
    fn spawn_with_config(config: &Path, cache: PathBuf, cred: DaemonCredentials) -> Self {
        Self::spawn_with_env(config, cache, cred, &[])
    }

    fn spawn_with_env(
        config: &Path,
        cache: PathBuf,
        cred: DaemonCredentials,
        envs: &[(&str, &str)],
    ) -> Self {
        std::fs::create_dir_all(&cache).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_crossh-daemon"));
        command
            .env("CROSSH_CONFIG_DIR", config)
            .env("CROSSH_CACHE_DIR", &cache)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (key, value) in envs {
            command.env(key, value);
        }
        let child = command.spawn().expect("spawn crossh-daemon");
        let mut daemon = Self {
            cache,
            cred,
            child: Some(child),
        };
        daemon.wait_ready();
        daemon
    }

    fn wait_ready(&mut self) {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.cred.port));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                panic!("daemon exited before becoming ready: {status}");
            }
            if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok()
                && self.cache.join("daemon").join("daemon.port").is_file()
            {
                return;
            }
            if Instant::now() >= deadline {
                panic!(
                    "daemon LAN listener never became ready on {}",
                    self.cred.port
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn loopback_addr(&self) -> (u16, String) {
        let path = self.cache.join("daemon").join("daemon.port");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let mut lines = text.lines();
                if let (Some(port), Some(token)) = (lines.next(), lines.next())
                    && let Ok(port) = port.trim().parse::<u16>()
                    && TcpStream::connect(("127.0.0.1", port)).is_ok()
                {
                    return (port, token.trim().to_string());
                }
            }
            if Instant::now() >= deadline {
                panic!("daemon loopback port file never appeared");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn binding(&self, name: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "127.0.0.1".to_string(),
            port: self.cred.port,
            fingerprint: self.cred.fingerprint().unwrap(),
            token: self.cred.token.clone(),
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git should run");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn read_raw_frame(stream: &mut TcpStream) -> io::Result<(MessageKind, Vec<u8>)> {
    let mut head = [0u8; 5];
    stream.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad frame length",
        ));
    }
    let mut full = vec![0u8; 4 + len];
    full[..5].copy_from_slice(&head);
    stream.read_exact(&mut full[5..])?;
    decode_frame(&full).map_err(io::Error::other)
}

fn send_raw_frame(stream: &mut TcpStream, kind: MessageKind, payload: &[u8]) -> io::Result<()> {
    stream.write_all(&encode_frame(kind, payload)?)?;
    stream.flush()
}

fn raw_connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn raw_handshake(stream: &mut TcpStream, token: &str, caps: &[&str]) -> HandshakeOk {
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: caps.iter().map(|cap| cap.to_string()).collect(),
        token: token.to_string(),
    };
    send_raw_frame(
        stream,
        MessageKind::Hello,
        &serde_json::to_vec(&hello).unwrap(),
    )
    .unwrap();
    let (kind, payload) = read_raw_frame(stream).unwrap();
    assert_eq!(kind, MessageKind::Welcome);
    serde_json::from_slice(&payload).unwrap()
}

fn read_error(stream: &mut TcpStream) -> ErrorPayload {
    let (kind, payload) = read_raw_frame(stream).unwrap();
    assert_eq!(kind, MessageKind::Error);
    serde_json::from_slice(&payload).unwrap()
}

#[cfg(unix)]
async fn read_async_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<(MessageKind, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).await?;
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad frame"));
    }
    let mut payload = vec![0u8; len - 1];
    r.read_exact(&mut payload).await?;
    let mut whole = Vec::with_capacity(4 + len);
    whole.extend_from_slice(&head[..4]);
    whole.push(head[4]);
    whole.extend_from_slice(&payload);
    decode_frame(&whole).map_err(io::Error::other)
}

#[cfg(unix)]
async fn send_async_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    kind: MessageKind,
    payload: &[u8],
) -> io::Result<()> {
    w.write_all(&encode_frame(kind, payload)?).await
}

#[cfg(unix)]
async fn async_handshake<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    token: &str,
    caps: &[&str],
) -> HandshakeOk {
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: caps.iter().map(|cap| cap.to_string()).collect(),
        token: token.to_string(),
    };
    send_async_frame(w, MessageKind::Hello, &serde_json::to_vec(&hello).unwrap())
        .await
        .unwrap();
    let (kind, payload) = read_async_frame(r).await.unwrap();
    assert_eq!(kind, MessageKind::Welcome);
    serde_json::from_slice(&payload).unwrap()
}

#[cfg(unix)]
fn scratch_create_request(
    cwd: Option<&str>,
    env: Option<Vec<(String, String)>>,
    command: Option<Vec<String>>,
) -> CreateRequest {
    CreateRequest {
        shell: None,
        cwd: cwd.map(str::to_string),
        cols: 100,
        rows: 30,
        command,
        env,
        scratch: true,
    }
}

fn protocol_gates_against_real_daemon(port: u16, token: &str) {
    // 握手首帧非 Hello：固定错误后断开，不泄露会话信息。
    let mut stream = raw_connect(port);
    send_raw_frame(&mut stream, MessageKind::GitRequest, b"{}").unwrap();
    let error = read_error(&mut stream);
    assert_eq!(error.code, "handshake");
    assert_eq!(error.message, "expected hello");
    assert!(
        read_raw_frame(&mut stream).is_err(),
        "首帧错误后 daemon 必须关闭连接"
    );

    // 畸形 Hello：固定错误后断开。
    let mut stream = raw_connect(port);
    send_raw_frame(&mut stream, MessageKind::Hello, b"not-json").unwrap();
    let error = read_error(&mut stream);
    assert_eq!(error.code, "handshake");
    assert_eq!(error.message, "bad hello");
    assert!(read_raw_frame(&mut stream).is_err());

    // 未协商能力：Git/Note 请求返回固定错误，连接保持可用。
    let mut stream = raw_connect(port);
    let welcome = raw_handshake(&mut stream, token, &[]);
    assert!(
        welcome.capabilities.is_empty(),
        "未声明能力时协商结果为空: {:?}",
        welcome.capabilities
    );
    let git_request = GitRequest {
        request_id: 1,
        op: GitRequestOp::Status {
            path: "/srv/secret-repo".to_string(),
        },
    };
    send_raw_frame(
        &mut stream,
        MessageKind::GitRequest,
        &serde_json::to_vec(&git_request).unwrap(),
    )
    .unwrap();
    let error = read_error(&mut stream);
    assert_eq!(error.code, "capability_required");
    assert!(error.message.contains("git-v1"));
    assert!(!error.message.contains("/srv/secret-repo"));

    let note_request = NoteRequest {
        request_id: 2,
        op: NoteRequestOp::List,
    };
    send_raw_frame(
        &mut stream,
        MessageKind::NoteRequest,
        &serde_json::to_vec(&note_request).unwrap(),
    )
    .unwrap();
    let error = read_error(&mut stream);
    assert_eq!(error.code, "capability_required");
    assert!(error.message.contains("note-v1"));

    send_raw_frame(&mut stream, MessageKind::List, &[]).unwrap();
    let (kind, _) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::Listed, "能力错误不得断开连接");

    // 已协商能力后的畸形请求：固定错误、保持连接。
    let mut stream = raw_connect(port);
    let welcome = raw_handshake(
        &mut stream,
        token,
        &[capabilities::GIT_V1, capabilities::NOTE_V1],
    );
    assert!(
        welcome
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::GIT_V1)
    );
    send_raw_frame(&mut stream, MessageKind::GitRequest, b"{bad").unwrap();
    let (kind, payload) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::Error);
    let error: ErrorPayload = serde_json::from_slice(&payload).unwrap();
    assert_eq!(error.code, "bad_request");
    assert_eq!(error.message, "malformed git request");
    assert!(!String::from_utf8_lossy(&payload).contains("{bad"));

    send_raw_frame(&mut stream, MessageKind::NoteRequest, b"{bad").unwrap();
    let error = read_error(&mut stream);
    assert_eq!(error.code, "bad_request");
    assert_eq!(error.message, "malformed note request");

    let bad_path = GitRequest {
        request_id: 42,
        op: GitRequestOp::Status {
            path: "bad\npath".to_string(),
        },
    };
    send_raw_frame(
        &mut stream,
        MessageKind::GitRequest,
        &serde_json::to_vec(&bad_path).unwrap(),
    )
    .unwrap();
    let (kind, payload) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::GitReply);
    let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
    assert_eq!(chunk.request_id, 42);
    assert!(chunk.done);
    let error = chunk.error.unwrap();
    assert_eq!(error.code, "bad_request");
    assert!(!error.message.contains("bad\npath"));

    // 嵌套路径同样必须在 daemon 侧被拒绝：Diff 的客户端 FileChange.path、Discard 的 .git。
    let bad_diff = GitRequest {
        request_id: 43,
        op: GitRequestOp::Diff {
            path: "/srv/repo".to_string(),
            entry: FileChange {
                path: "/etc/passwd".to_string(),
                orig_path: None,
                status: ChangeStatus::Untracked,
                staged: false,
                insertions: 0,
                deletions: 0,
            },
            staged: false,
        },
    };
    send_raw_frame(
        &mut stream,
        MessageKind::GitRequest,
        &serde_json::to_vec(&bad_diff).unwrap(),
    )
    .unwrap();
    let (kind, payload) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::GitReply);
    let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
    assert_eq!(chunk.request_id, 43);
    assert!(chunk.chunk.is_empty());
    let error = chunk.error.unwrap();
    assert_eq!(error.code, "bad_request");
    assert!(!error.message.contains("/etc/passwd"));

    let bad_discard = GitRequest {
        request_id: 44,
        op: GitRequestOp::RunOperation {
            path: "/srv/repo".to_string(),
            operation: GitOperation::Discard(vec![".git".to_string()]),
        },
    };
    send_raw_frame(
        &mut stream,
        MessageKind::GitRequest,
        &serde_json::to_vec(&bad_discard).unwrap(),
    )
    .unwrap();
    let (kind, payload) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::GitReply);
    let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
    assert_eq!(chunk.request_id, 44);
    assert!(chunk.chunk.is_empty());
    assert_eq!(chunk.error.unwrap().code, "bad_request");

    send_raw_frame(&mut stream, MessageKind::List, &[]).unwrap();
    let (kind, _) = read_raw_frame(&mut stream).unwrap();
    assert_eq!(kind, MessageKind::Listed, "畸形请求后连接必须保持可用");
}

#[test]
fn remote_git_note_roundtrip_isolation_reconnect_and_daemon_restart() {
    let captured_logs = Arc::new(Mutex::new(Vec::new()));
    assert!(
        log::set_boxed_logger(Box::new(CaptureLogger(captured_logs.clone()))).is_ok(),
        "integration test captures viewer/client logs"
    );
    log::set_max_level(log::LevelFilter::Trace);
    let root = TestRoot::new("full");
    let config = root.0.join("config");
    let cache = root.0.join("cache");
    std::fs::create_dir_all(&config).unwrap();
    // 预置损坏笔记库：首次打开由 daemon 洗库并回报 recovered_from。
    std::fs::write(config.join("note.db"), b"not a sqlite database").unwrap();

    let repo = root.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init"]);
    git(&repo, &["config", "user.name", "Crossh Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-m", "initial"]);

    let port = free_port();
    let cred = remote::generate_credentials(port).unwrap();
    remote::save_daemon_credentials_in(&config, &cred).unwrap();
    let mut daemon = Daemon::spawn_with_config(&config, cache, cred.clone());

    let (loopback_port, loopback_token) = daemon.loopback_addr();
    protocol_gates_against_real_daemon(loopback_port, &loopback_token);

    let binding = daemon.binding("linux");
    let repo_path = repo.to_string_lossy().into_owned();
    let local_git = GitBackend::local();
    let remote_git = GitBackend::remote(&binding);
    let remote_notes = NoteBackend::remote(&binding);
    assert!(local_git.is_local());
    assert!(!remote_git.is_local());
    assert!(!remote_notes.is_local());
    assert_eq!(remote_git.target(), &DataTarget::from_binding(&binding));
    assert_ne!(DataTarget::from_binding(&binding), DataTarget::Local);

    // 凭据脱敏：Debug 展示不含 token/fingerprint。
    let data_client = DataClient::new(&binding);
    for text in [
        format!("{binding:?}"),
        format!("{:?}", binding.addr()),
        format!("{data_client:?}"),
    ] {
        assert!(!text.contains(&binding.token), "token leaked: {text}");
        assert!(
            !text.contains(&binding.fingerprint),
            "fingerprint leaked: {text}"
        );
    }

    // Git 查询：远端 daemon 判定仓库状态；本机不存在路径不误报。
    assert!(remote_git.status(&repo_path).unwrap().is_some());
    assert!(
        remote_git
            .status("/crossh-definitely-missing-repo")
            .unwrap()
            .is_none()
    );

    // 远端扫描、diff、暂存、提交都应改变 daemon 侧真实仓库。
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let scan = remote_git.scan_changes(&repo_path).unwrap();
    let change = scan
        .changes
        .iter()
        .find(|change| change.path == "a.txt" && !change.staged)
        .cloned()
        .expect("modified a.txt should be reported unstaged");
    let diff = remote_git
        .diff(&repo_path, &change, false)
        .unwrap()
        .expect("diff should be present");
    assert!(!diff.lines.is_empty());
    remote_git
        .execute(&repo_path, &GitOperation::Stage(vec!["a.txt".to_string()]))
        .unwrap();
    let staged = remote_git.scan_changes(&repo_path).unwrap();
    assert!(
        staged
            .changes
            .iter()
            .any(|change| change.path == "a.txt" && change.staged),
        "stage 操作应经 daemon 落到索引: {:?}",
        staged.changes
    );
    remote_git
        .execute(
            &repo_path,
            &GitOperation::Commit("remote commit".to_string()),
        )
        .unwrap();
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "remote commit",
        "远端写操作必须真实提交到仓库"
    );
    let history = remote_git.list_history(&repo_path, 10).unwrap();
    let commit = history
        .entries
        .iter()
        .find(|entry| entry.subject == "remote commit")
        .expect("remote commit should be in remote history");
    assert_eq!(
        remote_git
            .show_commit(&repo_path, &commit.id)
            .unwrap()
            .summary
            .subject,
        "remote commit"
    );
    let commit_file = remote_git
        .show_commit_file(&repo_path, &commit.id, "a.txt", None)
        .unwrap();
    assert!(
        commit_file.is_some(),
        "ShowCommitFile 必须经 daemon 往返返回类型化 diff"
    );
    assert!(!remote_git.list_branches(&repo_path).unwrap().is_empty());
    std::fs::write(repo.join("a.txt"), "stash me\n").unwrap();
    remote_git
        .execute(&repo_path, &GitOperation::StashPush)
        .unwrap();
    let stashes = remote_git.list_stashes(&repo_path).unwrap();
    assert_eq!(stashes.len(), 1, "非空 stash 必须经 daemon 往返");
    remote_git
        .execute(
            &repo_path,
            &GitOperation::StashDrop("stash@{0}".to_string()),
        )
        .unwrap();
    assert!(remote_git.list_stashes(&repo_path).unwrap().is_empty());
    assert!(remote_git.list_remotes(&repo_path).unwrap().is_empty());
    remote_git
        .execute(
            &repo_path,
            &GitOperation::AddRemote {
                name: "test-remote".to_string(),
                url: "https://example.invalid/repo.git".to_string(),
            },
        )
        .unwrap();
    let remotes = remote_git.list_remotes(&repo_path).unwrap();
    assert!(
        remotes.iter().any(|remote| remote.name == "test-remote"),
        "非空 remote 必须经 daemon 往返"
    );
    remote_git
        .execute(
            &repo_path,
            &GitOperation::RemoveRemote("test-remote".to_string()),
        )
        .unwrap();
    assert!(remote_git.list_remotes(&repo_path).unwrap().is_empty());
    assert!(!remote_git.list_worktrees(&repo_path).unwrap().is_empty());
    assert!(!remote_git.is_worktree_dirty(&repo_path).unwrap());
    assert!(remote_git.worktree_exists(&repo_path).unwrap());
    assert!(
        !remote_git
            .worktree_exists(&format!("{repo_path}-missing-worktree"))
            .unwrap()
    );
    let plain_dir = root.0.join("plain-dir");
    std::fs::create_dir_all(&plain_dir).unwrap();
    assert!(
        !remote_git
            .worktree_exists(&plain_dir.to_string_lossy())
            .unwrap(),
        "非 worktree 的普通目录不得被 WorktreeExists 判为可打开"
    );
    let bare_repo = root.0.join("bare.git");
    std::fs::create_dir_all(&bare_repo).unwrap();
    git(&bare_repo, &["init", "--bare"]);
    let bare_path = bare_repo.to_string_lossy().into_owned();
    assert!(remote_git.worktree_exists(&bare_path).unwrap());
    assert!(local_git.worktree_exists(&bare_path).unwrap());
    assert!(
        !local_git
            .worktree_exists(&plain_dir.to_string_lossy())
            .unwrap()
    );

    // 笔记：daemon 侧损坏库恢复提示、CRUD、搜索、错误码与 purge。
    let open = remote_notes.open().unwrap();
    let backup = open.recovered_from.expect("应回报洗库备份路径");
    assert!(
        Path::new(&backup).is_file(),
        "备份路径必须真实存在: {backup}"
    );

    let created = remote_notes
        .create("alpha beta", Some("op-create"))
        .unwrap();
    let retried = remote_notes
        .create("alpha beta", Some("op-create"))
        .unwrap();
    assert_eq!(created.id, retried.id, "同进程 op_id 重试不得重复 create");
    assert_eq!(remote_notes.list().unwrap().len(), 1);
    let found = remote_notes.search("alpha").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, created.id);

    // 本机笔记库与远端目标互不串数据。
    let local_db = root.0.join("local-note.db");
    let local_notes = NoteBackend::local(NoteStore::open(&local_db).unwrap());
    assert!(local_notes.is_local());
    local_notes.create("local only", None).unwrap();
    let local_list = local_notes.list().unwrap();
    assert_eq!(local_list.len(), 1);
    assert_eq!(local_list[0].content, "local only");
    assert!(
        remote_notes
            .list()
            .unwrap()
            .iter()
            .all(|note| note.content != "local only")
    );
    assert!(remote_notes.search("local only").unwrap().is_empty());
    assert!(local_notes.search("alpha").unwrap().is_empty());

    // 稳定错误码透传。
    assert_eq!(remote_notes.create("", None).unwrap_err(), "empty_content");
    let big = "x".repeat(MAX_CONTENT_BYTES + 1);
    assert_eq!(
        remote_notes.create(&big, None).unwrap_err(),
        "content_too_large"
    );
    assert_eq!(
        remote_notes.update(9_999_999, "missing", None).unwrap_err(),
        "not_found"
    );

    let updated = remote_notes
        .update(created.id, "gamma delta", Some("op-update"))
        .unwrap();
    assert_eq!(updated.content, "gamma delta");
    let updated_retry = remote_notes
        .update(created.id, "gamma delta", Some("op-update"))
        .unwrap();
    assert_eq!(updated_retry.id, created.id);
    remote_notes.set_pinned(created.id, true).unwrap();
    assert!(remote_notes.list().unwrap()[0].pinned);
    remote_notes.delete(created.id).unwrap();
    assert!(remote_notes.list().unwrap().is_empty());
    remote_notes.restore(created.id).unwrap();
    assert_eq!(remote_notes.list().unwrap().len(), 1);
    remote_notes.delete(created.id).unwrap();
    assert_eq!(remote_notes.purge_deleted(0).unwrap(), 1);
    assert!(remote_notes.list().unwrap().is_empty());

    // 多客户端并发写：两个独立 DataClient 连接由 daemon 串行化。
    let second_notes = NoteBackend::remote(&binding);
    let update_race = remote_notes.create("race base", None).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let (first_updater, second_updater) = (remote_notes.clone(), second_notes.clone());
    let race_id = update_race.id;
    let first_gate = barrier.clone();
    let second_gate = barrier.clone();
    let first_thread = std::thread::spawn(move || {
        first_gate.wait();
        first_updater.update(race_id, "writer one", None)
    });
    let second_thread = std::thread::spawn(move || {
        second_gate.wait();
        second_updater.update(race_id, "writer two", None)
    });
    assert!(first_thread.join().unwrap().is_ok());
    assert!(second_thread.join().unwrap().is_ok());
    let final_content = remote_notes
        .list()
        .unwrap()
        .into_iter()
        .find(|note| note.id == race_id)
        .expect("并发更新后笔记仍存在")
        .content;
    assert!(
        final_content == "writer one" || final_content == "writer two",
        "并发 update 结果不得损坏: {final_content}"
    );

    let delete_race = remote_notes.create("delete race base", None).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let (first_racer, second_racer) = (remote_notes.clone(), second_notes.clone());
    let delete_id = delete_race.id;
    let delete_gate = barrier.clone();
    let update_gate = barrier.clone();
    let delete_thread = std::thread::spawn(move || {
        delete_gate.wait();
        first_racer.delete(delete_id)
    });
    let update_thread = std::thread::spawn(move || {
        update_gate.wait();
        second_racer.update(delete_id, "race updated", None)
    });
    assert!(
        delete_thread.join().unwrap().is_ok(),
        "并发 delete 最终必须成功"
    );
    let update_outcome = update_thread.join().unwrap();
    let expected_content = match update_outcome {
        Ok(_) => "race updated",
        Err(error) => {
            assert_eq!(error, "not_found", "删除先完成时更新必须收到 not_found");
            "delete race base"
        }
    };
    assert!(
        remote_notes
            .list()
            .unwrap()
            .iter()
            .all(|note| note.id != delete_id),
        "删除后 list 不得包含该笔记"
    );
    remote_notes.restore(delete_id).unwrap();
    let restored = remote_notes
        .list()
        .unwrap()
        .into_iter()
        .find(|note| note.id == delete_id)
        .expect("restore 后笔记可见");
    assert_eq!(restored.content, expected_content);
    remote_notes.delete(race_id).unwrap();
    remote_notes.delete(delete_id).unwrap();
    let _ = remote_notes.purge_deleted(0).unwrap();
    assert!(remote_notes.list().unwrap().is_empty());

    // 重启前准备：同一 op_id 已去重；重启后 daemon 内存 op_id 缓存丢失。
    let restart_note = remote_notes
        .create("restart me", Some("op-restart"))
        .unwrap();
    let restart_retry = remote_notes
        .create("restart me", Some("op-restart"))
        .unwrap();
    assert_eq!(restart_note.id, restart_retry.id);
    assert_eq!(remote_notes.list().unwrap().len(), 1);

    // 断线：可见错误、不含凭据；本地 Git/笔记不受 daemon 停机影响。
    daemon.stop();
    let git_error = remote_git.status(&repo_path).unwrap_err();
    assert!(!git_error.is_empty());
    let note_error = remote_notes.list().unwrap_err();
    assert!(!note_error.is_empty());
    for error in [&git_error, &note_error] {
        assert!(
            !error.contains(&binding.token),
            "token leaked in error: {error}"
        );
        assert!(
            !error.contains(&binding.fingerprint),
            "fingerprint leaked in error: {error}"
        );
    }
    assert!(
        local_git.status(&repo_path).unwrap().is_some(),
        "本地后端不得依赖远端 daemon"
    );
    assert_eq!(local_notes.list().unwrap().len(), 1);

    // 重启同一配置、新缓存目录：同一端口/凭证恢复，旧 backend 懒重连成功。
    let restarted_cache = root.0.join("cache-restarted");
    let mut restarted = Daemon::spawn_with_config(&config, restarted_cache, cred.clone());
    assert!(
        remote_git.status(&repo_path).unwrap().is_some(),
        "重启后同一 GitBackend 应懒重连成功"
    );
    assert_eq!(
        remote_notes.list().unwrap().len(),
        1,
        "重启后 daemon 侧笔记库保留，旧 NoteBackend 应懒重连成功"
    );
    let after_restart = remote_notes
        .create("restart me", Some("op-restart"))
        .unwrap();
    assert_ne!(
        after_restart.id, restart_note.id,
        "daemon 重启后 op_id 缓存丢失，重试会新建"
    );
    assert_eq!(remote_notes.list().unwrap().len(), 2);
    assert_eq!(
        local_notes.list().unwrap().len(),
        1,
        "远端读写不得写入本机笔记库"
    );

    // 同名绑定重新配对（不同指纹）与第二个远端目标：同仓库路径下互不串数据。
    let config2 = root.0.join("config-rebound");
    let cache2 = root.0.join("cache-rebound");
    std::fs::create_dir_all(&config2).unwrap();
    let port2 = free_port();
    let cred2 = remote::generate_credentials(port2).unwrap();
    remote::save_daemon_credentials_in(&config2, &cred2).unwrap();
    let mut rebound_daemon = Daemon::spawn_with_config(&config2, cache2, cred2.clone());
    let rebound_binding = rebound_daemon.binding("linux");
    assert_eq!(rebound_binding.name, binding.name, "同名重配");
    assert_ne!(
        DataTarget::from_binding(&rebound_binding),
        DataTarget::from_binding(&binding),
        "同名不同指纹必须得到不同目标身份"
    );
    let rebound_git = GitBackend::remote(&rebound_binding);
    assert!(
        rebound_git.status(&repo_path).unwrap().is_some(),
        "同名重配目标仍按自己 daemon 判定同一远端仓库路径"
    );
    let rebound_notes = NoteBackend::remote(&rebound_binding);
    rebound_notes.create("rebound daemon note", None).unwrap();
    assert_ne!(
        rebound_notes.list().unwrap()[0].content,
        "restart me",
        "新目标显示自己的笔记库"
    );
    assert!(
        remote_notes
            .list()
            .unwrap()
            .iter()
            .all(|note| note.content != "rebound daemon note"),
        "旧目标数据不得出现在同名重配目标"
    );
    rebound_daemon.stop();

    // 日志不得包含令牌子串或笔记正文。
    let private_marker = "private-body-marker-7c1e";
    remote_notes.create(private_marker, None).unwrap();
    let logs = captured_logs.lock().unwrap().join("\n");
    assert!(!logs.contains(&binding.token), "日志泄露 token: {logs}");
    assert!(
        !logs.contains(&rebound_binding.token),
        "日志泄露重配 token: {logs}"
    );
    assert!(!logs.contains(private_marker), "日志泄露笔记正文: {logs}");

    restarted.stop();
}

#[cfg(unix)]
type ScratchStream = (
    tokio::io::ReadHalf<remote::DaemonStream>,
    tokio::io::WriteHalf<remote::DaemonStream>,
);

#[cfg(unix)]
async fn reject_unnegotiated_remote_scratch(binding: &RemoteBinding) {
    let addr = binding.addr();
    let stream = remote::connect_stream(&addr).await.unwrap();
    let (mut r, mut w) = tokio::io::split(stream);
    let welcome = async_handshake(&mut r, &mut w, &binding.token, &[]).await;
    assert!(
        !welcome
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::REMOTE_SCRATCH_V1)
    );
    let req = scratch_create_request(
        Some("/client-must-not-be-used"),
        Some(vec![(
            "CROSSH_REMOTE_SCRATCH_TEST".to_string(),
            "client-only".to_string(),
        )]),
        None,
    );
    send_async_frame(
        &mut w,
        MessageKind::Create,
        &serde_json::to_vec(&req).unwrap(),
    )
    .await
    .unwrap();
    let (kind, payload) = read_async_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Error);
    let error: ErrorPayload = serde_json::from_slice(&payload).unwrap();
    assert_eq!(error.code, "capability_required");
    send_async_frame(&mut w, MessageKind::List, &[])
        .await
        .unwrap();
    let (kind, payload) = read_async_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Listed);
    let listed: ListReply = serde_json::from_slice(&payload).unwrap();
    assert!(
        listed.sessions.is_empty(),
        "unnegotiated remote scratch must not create a session"
    );
}

#[cfg(unix)]
async fn create_remote_scratch_session(
    binding: &RemoteBinding,
    remote_home_text: &str,
) -> (ScratchStream, String) {
    let addr = binding.addr();
    let stream = remote::connect_stream(&addr).await.unwrap();
    let (mut r, mut w) = tokio::io::split(stream);
    let welcome = async_handshake(
        &mut r,
        &mut w,
        &binding.token,
        &[capabilities::REMOTE_SCRATCH_V1, capabilities::WORKSPACE_V1],
    )
    .await;
    assert!(
        welcome
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::REMOTE_SCRATCH_V1)
    );
    let bad = scratch_create_request(
        None,
        None,
        Some(vec!["echo".to_string(), "nope".to_string()]),
    );
    send_async_frame(
        &mut w,
        MessageKind::Create,
        &serde_json::to_vec(&bad).unwrap(),
    )
    .await
    .unwrap();
    let (kind, payload) = read_async_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Error);
    let error: ErrorPayload = serde_json::from_slice(&payload).unwrap();
    assert_eq!(error.code, "bad_request");

    let valid = scratch_create_request(
        Some("/client-must-not-be-used"),
        Some(vec![
            (
                "CROSSH_REMOTE_SCRATCH_TEST".to_string(),
                "client-only".to_string(),
            ),
            ("HOME".to_string(), "/client-home".to_string()),
        ]),
        None,
    );
    send_async_frame(
        &mut w,
        MessageKind::Create,
        &serde_json::to_vec(&valid).unwrap(),
    )
    .await
    .unwrap();
    let (kind, payload) = read_async_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Created);
    let created: CreatedReply = serde_json::from_slice(&payload).unwrap();
    let sid = created.session.id.clone();
    assert_eq!(created.session.cwd.as_deref(), Some(remote_home_text));
    assert!(created.session.project_id.is_none());
    assert!(created.session.tab_id.is_none());
    assert!(created.session.pane_id.is_none());
    let (kind, payload) = read_async_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Attached);
    let attached: AttachedReply = serde_json::from_slice(&payload).unwrap();
    assert_eq!(attached.session.id, sid);
    ((r, w), sid)
}

#[cfg(unix)]
async fn assert_scratch_shell_io(
    r: &mut tokio::io::ReadHalf<remote::DaemonStream>,
    w: &mut tokio::io::WriteHalf<remote::DaemonStream>,
    remote_home_text: &str,
) {
    let input = b"printf 'SCRATCH_MARK:%s:%s:%s\\n' \"$PWD\" \"$CROSSH_REMOTE_SCRATCH_TEST\" \"$(stty size)\"\n";
    send_async_frame(w, MessageKind::Input, input)
        .await
        .unwrap();
    let expected = format!("SCRATCH_MARK:{remote_home_text}:daemon-only:30 100");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut output = Vec::new();
    loop {
        if String::from_utf8_lossy(&output).contains(&expected) {
            break;
        }
        let (kind, payload) = tokio::time::timeout_at(deadline, read_async_frame(r))
            .await
            .unwrap()
            .unwrap();
        match kind {
            MessageKind::Output => {
                let (_, bytes) = decode_output(&payload).unwrap();
                output.extend_from_slice(&bytes);
            }
            MessageKind::Exited => panic!("scratch shell exited before marker"),
            _ => {}
        }
    }
    let text = String::from_utf8_lossy(&output);
    assert!(
        text.contains(&expected),
        "missing daemon shell output: {text:?}"
    );
    assert!(!text.contains("/client-must-not-be-used"));
    assert!(!text.contains("client-only"));
}

#[cfg(unix)]
async fn assert_scratch_close(
    r: &mut tokio::io::ReadHalf<remote::DaemonStream>,
    w: &mut tokio::io::WriteHalf<remote::DaemonStream>,
    watcher: &mut crossh_session::Client,
    sid: &str,
) {
    send_async_frame(
        w,
        MessageKind::Close,
        &serde_json::to_vec(&CloseRequest {
            id: sid.to_string(),
        })
        .unwrap(),
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (kind, payload) = tokio::time::timeout_at(deadline, read_async_frame(r))
            .await
            .unwrap()
            .unwrap();
        if kind == MessageKind::Exited {
            let exited: ExitedNotice = serde_json::from_slice(&payload).unwrap();
            assert_eq!(exited.id, sid);
            break;
        }
    }
    let mut removed = false;
    for _ in 0..50 {
        let sessions = watcher.list().await.unwrap();
        if sessions.iter().all(|session| session.id != sid) {
            removed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(removed, "closed scratch session must be removed from list");
}

/// 远端临时终端：真实 daemon/TLS 下的能力门控、daemon 主目录/环境归属、
/// 输入输出与关闭，以及不进入工作区快照。
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_scratch_terminal_uses_daemon_home_env_and_capability_gates() {
    let root = TestRoot::new("scratch");
    let config = root.0.join("config");
    let cache = root.0.join("cache");
    std::fs::create_dir_all(&config).unwrap();
    let remote_home = root.0.join("daemon-home");
    std::fs::create_dir_all(&remote_home).unwrap();
    let remote_home_text = remote_home.to_string_lossy().into_owned();
    let port = free_port();
    let cred = remote::generate_credentials(port).unwrap();
    remote::save_daemon_credentials_in(&config, &cred).unwrap();
    let mut daemon = Daemon::spawn_with_env(
        &config,
        cache,
        cred.clone(),
        &[
            ("HOME", remote_home_text.as_str()),
            ("CROSSH_REMOTE_SCRATCH_TEST", "daemon-only"),
        ],
    );
    let binding = daemon.binding("linux");
    let addr = binding.addr();

    // 本机回环即便协商具备能力也不是远端连接：拒绝 scratch，连接保持存活。
    let (loopback_port, loopback_token) = daemon.loopback_addr();
    {
        let mut stream = raw_connect(loopback_port);
        let welcome = raw_handshake(
            &mut stream,
            &loopback_token,
            &[capabilities::REMOTE_SCRATCH_V1],
        );
        assert!(
            welcome
                .capabilities
                .iter()
                .any(|cap| cap == capabilities::REMOTE_SCRATCH_V1)
        );
        let req = scratch_create_request(None, None, None);
        send_raw_frame(
            &mut stream,
            MessageKind::Create,
            &serde_json::to_vec(&req).unwrap(),
        )
        .unwrap();
        let error = read_error(&mut stream);
        assert_eq!(error.code, "capability_required");
        send_raw_frame(&mut stream, MessageKind::List, &[]).unwrap();
        let (kind, payload) = read_raw_frame(&mut stream).unwrap();
        assert_eq!(kind, MessageKind::Listed);
        let listed: ListReply = serde_json::from_slice(&payload).unwrap();
        assert!(
            listed.sessions.is_empty(),
            "loopback scratch must not create a session: {:?}",
            listed.sessions
        );
    }

    // 远端连接未协商 remote-scratch-v1：拒绝且不创建会话，连接保持可用。
    reject_unnegotiated_remote_scratch(&binding).await;

    // 协商具备能力：非空 command 拒绝但连接存活；合法 scratch 忽略客户端 cwd/env。
    let ((mut r, mut w), sid) = create_remote_scratch_session(&binding, &remote_home_text).await;

    // 会话存在但无工作区归属，不出现在工作区快照。
    let mut watcher = crossh_session::Client::connect_to(&addr).await.unwrap();
    let sessions = watcher.list().await.unwrap();
    let listed = sessions
        .iter()
        .find(|session| session.id == sid)
        .expect("scratch session should be listed");
    assert!(listed.project_id.is_none());
    assert!(listed.tab_id.is_none());
    assert!(listed.pane_id.is_none());
    let snapshot = watcher.workspace_get().await.unwrap();
    assert!(
        snapshot.projects.is_empty(),
        "remote scratch must not enter workspace snapshot"
    );

    // 输入在 daemon shell 执行：cwd=daemon 主目录、env=daemon 环境、尺寸=请求值。
    assert_scratch_shell_io(&mut r, &mut w, &remote_home_text).await;

    // 显式 Close 结束会话并从 daemon 会话表移除。
    assert_scratch_close(&mut r, &mut w, &mut watcher, &sid).await;
    daemon.stop();
}
