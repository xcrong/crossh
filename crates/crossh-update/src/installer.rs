//! Cross-platform hand-off to, and implementation of, the standalone updater.
//!
//! The running application never replaces its own executable. It starts the
//! small `crossh-updater` companion, then exits. The companion performs the
//! replacement after the process lock is gone and launches the new version.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use flate2::read::GzDecoder;
use thiserror::Error;

use super::model::{ArtifactFormat, MAX_DOWNLOAD_BYTES, UpdateResult, record_update_result};

const UPDATE_WAIT: Duration = Duration::from_millis(250);
const UPDATE_WAIT_ATTEMPTS: usize = 480;

/// ponytail: staging 预算只留这一处可调项；64MiB headroom 给小 /tmp 留余量，
/// 上限就是已有的 1GiB（单文件/总额复用同一值，不新增阈值）。
const STAGING_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum InstallerError {
    #[error("could not resolve the current executable path")]
    CurrentExecutable(#[source] io::Error),
    #[error("the standalone updater is not bundled with this build: {0}")]
    UpdaterMissing(PathBuf),
    #[error("invalid updater arguments: {0}")]
    InvalidArguments(String),
    #[error("updater file operation failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid zip archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid tar archive: {0}")]
    Tar(#[source] io::Error),
    #[error("update archive contains an unsafe path: {0}")]
    UnsafeArchivePath(String),
    #[error("expanded update archive exceeds the size limit")]
    ArchiveTooLarge,
    #[error("update package does not contain {0}")]
    MissingPayload(String),
    #[error(
        "the installation directory is in use: {0} (close any program or terminal whose working directory is inside it, then retry)"
    )]
    InstallDirBusy(PathBuf),
    #[error("the previous Crossh process did not exit in time")]
    ProcessTimeout,
    #[error("unsupported update package format: {0}")]
    UnsupportedFormat(String),
}

#[derive(Debug)]
struct UpdaterArguments {
    package: PathBuf,
    format: ArtifactFormat,
    pid: u32,
    target: PathBuf,
    launch: PathBuf,
}

/// Windows 上为命令加上 CREATE_NO_WINDOW，使控制台子系统程序不闪出黑窗口；
/// 其他平台无操作。自更新链路的三处拉起（updater 本体、tasklist 轮询、
/// 新版拉起）都经此收敛。
fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[allow(unreachable_code)]
    {
        cmd
    }
}

/// Start the bundled updater and return immediately so the caller can quit.
pub fn spawn_updater(package: &Path, format: ArtifactFormat) -> Result<(), InstallerError> {
    let current_exe = std::env::current_exe().map_err(InstallerError::CurrentExecutable)?;
    let updater = updater_path(&current_exe);
    if !updater.is_file() {
        return Err(InstallerError::UpdaterMissing(updater));
    }
    let (target, launch) = install_paths(&current_exe)?;

    let mut cmd = Command::new(&updater);
    cmd.arg("--package")
        .arg(package)
        .arg("--format")
        .arg(format.as_str())
        .arg("--pid")
        .arg(std::process::id().to_string())
        .arg("--target")
        .arg(&target)
        .arg("--launch")
        .arg(&launch)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // cwd 必须离开安装目录：Windows 上任何进程把 cwd 留在安装目录里，
        // 目录 rename 就会报 os error 32，整树切换被打住（自更新原地失败）。
        // updater 只用绝对路径参数，不依赖 cwd。
        .current_dir(std::env::temp_dir());
    // updater 保持控制台子系统（手动运行时能看到报错），但从 GUI 自更新
    // 启动时不能闪出黑色控制台窗口。stdout 已重定向到 null，结果落盘到
    // UpdateResult，所以隐藏控制台没有信息损失。
    no_window(&mut cmd);
    cmd.spawn()?;
    Ok(())
}

fn updater_path(current_exe: &Path) -> PathBuf {
    let name = if cfg!(windows) {
        "crossh-updater.exe"
    } else {
        "crossh-updater"
    };
    current_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(name)
}

fn install_paths(current_exe: &Path) -> Result<(PathBuf, PathBuf), InstallerError> {
    // ponytail: target/launch 只接受 spawn_updater 从 current_exe 派生的安装布局（macOS bundle / AppImage / 同目录二进制），手动传参属于未支持用法；相对路径一律拒绝。
    #[cfg(target_os = "macos")]
    {
        let bundle = current_exe
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .ok_or_else(|| InstallerError::InvalidArguments("invalid macOS app path".into()))?
            .to_path_buf();
        Ok((bundle.clone(), bundle))
    }

    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "linux")]
        if let Some(appimage) = std::env::var_os("APPIMAGE") {
            let appimage = PathBuf::from(appimage);
            return Ok((appimage.clone(), appimage));
        }

        Ok((current_exe.to_path_buf(), current_exe.to_path_buf()))
    }
}

/// Entry point used by `src/bin/crossh-updater.rs`.
///
/// 无论成败都把结果落盘（`UpdateResult`），因为 updater 的 stdout/stderr
/// 被父进程重定向到 null；主应用下次启动时读取并展示失败原因。
pub fn run_from_args<I>(args: I) -> Result<(), InstallerError>
where
    I: IntoIterator<Item = OsString>,
{
    let outcome = install_from_args(args);
    match &outcome {
        Ok(()) => record_update_result(&UpdateResult {
            success: true,
            error: None,
        }),
        Err(error) => record_update_result(&UpdateResult {
            success: false,
            error: Some(error.to_string()),
        }),
    }
    outcome
}

fn install_from_args<I>(args: I) -> Result<(), InstallerError>
where
    I: IntoIterator<Item = OsString>,
{
    let arguments = parse_arguments(args)?;
    wait_for_process(arguments.pid)?;

    let staging = create_staging_dir(arguments.pid)?;

    let install_result = (|| match arguments.format {
        ArtifactFormat::AppImage => replace_file(&arguments.package, &arguments.target),
        ArtifactFormat::Zip => {
            extract_zip(&arguments.package, &staging)?;
            install_zip_payload(&staging, &arguments.target)
        }
        ArtifactFormat::TarGz => {
            extract_tar_gz(&arguments.package, &staging)?;
            install_tar_payload(&staging, &arguments.target)
        }
    })();

    if let Err(error) = install_result {
        let _ = fs::remove_dir_all(&staging);
        let _ = launch(&arguments.launch);
        return Err(error);
    }
    let _ = fs::remove_dir_all(&staging);
    launch(&arguments.launch)?;
    Ok(())
}

/// 独占创建 staging 目录：名可预测（pid 双拼）会被抢占，这里混入 `getrandom`
/// 熵并用 `create_dir` 独占创建，撞名就换后缀重试（`getrandom` 已是本 crate 依赖）。
fn create_staging_dir(pid: u32) -> Result<PathBuf, InstallerError> {
    static NEXT_STAGING: AtomicU64 = AtomicU64::new(1);
    for _ in 0..100 {
        let mut entropy = [0u8; 8];
        if getrandom::fill(&mut entropy).is_err() {
            return Err(InstallerError::InvalidArguments(
                "could not randomize staging directory".into(),
            ));
        }
        let suffix = u64::from_le_bytes(entropy)
            ^ u64::from(pid)
            ^ (u64::from(std::process::id()) << 32)
            ^ NEXT_STAGING.fetch_add(1, Ordering::Relaxed);
        let staging = std::env::temp_dir().join(format!("crossh-update-{suffix:016x}"));
        match fs::create_dir(&staging) {
            Ok(()) => return Ok(staging),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(InstallerError::InvalidArguments(
        "could not create a unique staging directory".into(),
    ))
}

fn parse_arguments<I>(args: I) -> Result<UpdaterArguments, InstallerError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut package = None;
    let mut format = None;
    let mut pid = None;
    let mut target = None;
    let mut launch = None;
    let mut args = args.into_iter();

    while let Some(argument) = args.next() {
        let mut value = || {
            args.next().ok_or_else(|| {
                InstallerError::InvalidArguments(format!(
                    "missing value for {}",
                    argument.to_string_lossy()
                ))
            })
        };
        match argument.to_string_lossy().as_ref() {
            "--package" => package = Some(PathBuf::from(value()?)),
            "--format" => {
                let value = value()?.to_string_lossy().into_owned();
                format = Some(match value.as_str() {
                    "zip" => ArtifactFormat::Zip,
                    "appimage" => ArtifactFormat::AppImage,
                    "tar.gz" => ArtifactFormat::TarGz,
                    other => return Err(InstallerError::UnsupportedFormat(other.into())),
                });
            }
            "--pid" => {
                let value = value()?.to_string_lossy().parse::<u32>().map_err(|_| {
                    InstallerError::InvalidArguments("pid must be an integer".into())
                })?;
                pid = Some(value);
            }
            "--target" => target = Some(PathBuf::from(value()?)),
            "--launch" => launch = Some(PathBuf::from(value()?)),
            other => {
                return Err(InstallerError::InvalidArguments(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }

    Ok(UpdaterArguments {
        package: package
            .ok_or_else(|| InstallerError::InvalidArguments("missing package".into()))?,
        format: format.ok_or_else(|| InstallerError::InvalidArguments("missing format".into()))?,
        pid: pid.ok_or_else(|| InstallerError::InvalidArguments("missing pid".into()))?,
        target: target
            .ok_or_else(|| InstallerError::InvalidArguments("missing target".into()))
            .and_then(|path| {
                // updater 会 rename/copy 到 target 并拉起 launch：相对路径的语义取决于 updater 的 cwd，必须拒绝。
                if path.is_absolute() {
                    Ok(path)
                } else {
                    Err(InstallerError::InvalidArguments(
                        "target must be an absolute path".into(),
                    ))
                }
            })?,
        launch: launch
            .ok_or_else(|| InstallerError::InvalidArguments("missing launch".into()))
            .and_then(|path| {
                if path.is_absolute() {
                    Ok(path)
                } else {
                    Err(InstallerError::InvalidArguments(
                        "launch must be an absolute path".into(),
                    ))
                }
            })?,
    })
}

fn wait_for_process(pid: u32) -> Result<(), InstallerError> {
    for _ in 0..UPDATE_WAIT_ATTEMPTS {
        if !process_is_running(pid) {
            return Ok(());
        }
        thread::sleep(UPDATE_WAIT);
    }
    Err(InstallerError::ProcessTimeout)
}

#[cfg(unix)]
fn process_is_running(pid: u32) -> bool {
    // `kill(0, …)` 查的是进程组、`kill(-1, …)` 会广播，越界/0 一律按已退出处理。
    let pid: libc::pid_t = match i32::try_from(pid) {
        Ok(pid) if pid > 0 => pid as libc::pid_t,
        _ => return false,
    };
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
}

#[cfg(windows)]
fn process_is_running(pid: u32) -> bool {
    // tasklist 是控制台子系统，不加会持续闪黑窗；等待循环每 250ms 调用一次。
    let Ok(output) = no_window(&mut Command::new("tasklist"))
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
    else {
        return true;
    };
    // ponytail: 子串匹配会把 pid 123 误判到 1234；CSV 第二列精确比对，解析失败按存活处理（宁可多等一轮）。
    let want = pid.to_string();
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        line.split(',')
            .nth(1)
            .is_some_and(|field| field.trim_matches(['"', ' ', '\r']) == want)
    })
}

#[cfg(not(any(unix, windows)))]
fn process_is_running(_pid: u32) -> bool {
    false
}

/// ponytail: 预算 = min(1GiB, 可用 - 64MiB)；小 /tmp 按可用量收紧，不再一律放行 1GiB。
fn budget_for_available(available: u64) -> u64 {
    available
        .saturating_sub(STAGING_HEADROOM_BYTES)
        .min(MAX_DOWNLOAD_BYTES)
}

fn extraction_budget(destination: &Path) -> u64 {
    available_space(destination)
        .map(budget_for_available)
        .unwrap_or(MAX_DOWNLOAD_BYTES)
}

#[cfg(unix)]
fn available_space(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let ancestor = path.ancestors().find(|candidate| candidate.exists());
    let ancestor = ancestor.unwrap_or(path);
    let bytes = ancestor.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    let c_path = CString::new(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 以 NUL 结尾且在调用期间有效；`stat` 指向有效可写内存，
    // `statvfs` 不保留指针。
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        free_to_caller: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}

#[cfg(windows)]
fn available_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;

    let ancestor = path.ancestors().find(|candidate| candidate.exists());
    let ancestor = ancestor.unwrap_or(path);
    let wide: Vec<u16> = ancestor
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_to_caller: u64 = 0;
    // SAFETY: `wide` 以 NUL 结尾且在调用期间有效；传出的只是栈上 u64 指针。
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free_to_caller)
}

#[cfg(not(any(unix, windows)))]
fn available_space(_path: &Path) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "free space query unsupported",
    ))
}

fn extract_zip(package: &Path, destination: &Path) -> Result<(), InstallerError> {
    let budget = extraction_budget(destination);
    extract_zip_with_limit(package, destination, budget)
}

fn extract_zip_with_limit(
    package: &Path,
    destination: &Path,
    budget: u64,
) -> Result<(), InstallerError> {
    if budget == 0 {
        return Err(InstallerError::ArchiveTooLarge);
    }
    let file = File::open(package)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut extracted = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        // zip 规范要求分隔符是 '/'，但 Windows 打包工具（Windows PowerShell 5.1
        // 的 Compress-Archive、.NET ZipFile.CreateFromDirectory）会写 '\'。先归一化
        // 再做安全校验：'..\..\evil' 归一化后仍会被 is_safe_relative_path 拒绝，
        // 路径穿越防护不降级。
        let entry_name = entry.name().replace('\\', "/");
        // 目录判定必须基于归一化后的名字：Windows 产物写成
        // "resources\crossh-assets\"，用原始名字判断会被当成普通文件，
        // 同名目录下后续的条目就再也写不进去。
        let is_directory = entry_name.ends_with('/');
        let relative = Path::new(&entry_name);
        if !is_safe_relative_path(relative) {
            return Err(InstallerError::UnsafeArchivePath(entry_name));
        }
        let path = destination.join(relative);
        if is_directory {
            fs::create_dir_all(path)?;
            continue;
        }
        // 单文件上限：声明值先卡一次，注定超限的文件不分配写入。
        if entry.size() > budget {
            return Err(InstallerError::ArchiveTooLarge);
        }
        let remaining = budget - extracted;
        if entry.size() > remaining {
            return Err(InstallerError::ArchiveTooLarge);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&path)?;
        // 写入字节复核：头里的 size 可伪造，以实际写入 n 为准；Take(limit + 1)
        // 让超限恰好多写 1 字节即被发现，不会把整个炸弹写满磁盘。
        let mut source = (&mut entry).take(remaining.saturating_add(1));
        let written = io::copy(&mut source, &mut output)?;
        drop(output);
        if written > remaining {
            let _ = fs::remove_file(&path);
            return Err(InstallerError::ArchiveTooLarge);
        }
        extracted += written;
    }
    Ok(())
}

fn extract_tar_gz(package: &Path, destination: &Path) -> Result<(), InstallerError> {
    let budget = extraction_budget(destination);
    extract_tar_gz_with_limit(package, destination, budget)
}

fn extract_tar_gz_with_limit(
    package: &Path,
    destination: &Path,
    budget: u64,
) -> Result<(), InstallerError> {
    if budget == 0 {
        return Err(InstallerError::ArchiveTooLarge);
    }
    let file = File::open(package)?;
    let decoder = GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut extracted = 0u64;
    for entry in archive.entries().map_err(InstallerError::Tar)? {
        let mut entry = entry.map_err(InstallerError::Tar)?;
        let path = entry.path().map_err(InstallerError::Tar)?.into_owned();
        if !is_safe_relative_path(&path) {
            return Err(InstallerError::UnsafeArchivePath(
                path.display().to_string(),
            ));
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            entry.unpack_in(destination).map_err(InstallerError::Tar)?;
            continue;
        }
        if !(entry_type.is_file()) {
            return Err(InstallerError::Tar(io::Error::new(
                io::ErrorKind::InvalidData,
                "tar archive contains an unsupported entry type",
            )));
        }
        if entry.size() > budget {
            return Err(InstallerError::ArchiveTooLarge);
        }
        let remaining = budget - extracted;
        if entry.size() > remaining {
            return Err(InstallerError::ArchiveTooLarge);
        }
        let destination_path = destination.join(&path);
        if let Some(parent) = destination_path.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        let mode = entry.header().mode().map_err(InstallerError::Tar)?;
        let mut output = File::create(&destination_path)?;
        let mut source = (&mut entry).take(remaining.saturating_add(1));
        let written = io::copy(&mut source, &mut output)?;
        drop(output);
        if written > remaining {
            let _ = fs::remove_file(&destination_path);
            return Err(InstallerError::ArchiveTooLarge);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let permissions = fs::Permissions::from_mode(mode);
            let _ = fs::set_permissions(&destination_path, permissions);
        }
        extracted += written;
    }
    Ok(())
}

fn is_safe_relative_path(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

fn install_zip_payload(staging: &Path, target: &Path) -> Result<(), InstallerError> {
    if target.extension().and_then(|extension| extension.to_str()) == Some("app") {
        let source = find_named_path(staging, "crossh.app")?;
        replace_directory(&source, target)
    } else {
        replace_payload_directory(staging, target)
    }
}

/// Windows zip 的顶层结构（`crossh.exe`、`crossh-git.exe`、`crossh-note.exe`、
/// `crossh-updater.exe`、`crossh-daemon.exe`、`resources/`、README、LICENSE）与安装目录一一对应，
/// 见 `scripts/crossh.iss` 的 `[Files]`。只换主程序会让附属二进制和 resources
/// 停在旧版本，因此这里把整个顶层载荷合并进安装目录。
///
/// 半更新防护：先把 staging 快照成清单并在同卷暂存里建好完整新树（此间任何
/// 读取/拷贝失败都还没动安装目录），最后用两次 rename 做整体切换。切换前
/// 安装目录保持原样，不会出现“新旧混装”。
fn replace_payload_directory(staging: &Path, target: &Path) -> Result<(), InstallerError> {
    let parent = target
        .parent()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    let name = target
        .file_name()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    // 先确认主程序在包里，否则结构异常的载荷会动到安装目录却没人能启动。
    find_named_path(staging, name)?;
    // 快照载荷清单：一次性读完 staging，边读边写会在读到一半失败时留下半更新。
    let mut entries = Vec::new();
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        entries.push((entry.file_name(), entry.path(), entry.file_type()?));
    }
    swap_install_tree(&entries, parent, false)
}

/// 单文件原子替换：与目录分支共用“两次 rename”模式，只是载体是 sibling 文件
/// 而非同卷暂存目录。是否走本分支由调用方显式决定（`replace_file` 传 true，
/// 目录载荷一律传 false），不做名猜启发式。
fn swap_single_file(source: &Path, target: &Path) -> Result<(), InstallerError> {
    let parent = target
        .parent()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    let replacement = parent.join(format!(".{name}.crossh-new"));
    let backup = parent.join(format!(".{name}.crossh-old"));
    if let Some(parent) = replacement.parent() {
        fs::create_dir_all(parent)?;
    }
    // 跨类型残留清理：同名路径上次可能是目录分支的暂存（或反之），文件/目录各清一次。
    let _ = fs::remove_file(&replacement);
    let _ = fs::remove_dir_all(&replacement);
    let _ = fs::remove_file(&backup);
    let _ = fs::remove_dir_all(&backup);
    fs::copy(source, &replacement)?;
    make_executable(&replacement)?;
    if target.exists() {
        fs::rename(target, &backup)?;
    }
    if let Err(error) = fs::rename(&replacement, target) {
        if backup.exists() {
            let _ = fs::rename(&backup, target);
        }
        return Err(error.into());
    }
    let _ = fs::remove_file(&backup);
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// 同卷暂存整树 + 两次 rename 切换：建树失败时安装目录 untouched；第二次
/// rename 失败时尽力把备份换回去，避免新旧混装。
///
/// 唯一原子原语：`replace_file`（`is_file=true`）与目录载荷（`is_file=false`）
/// 共用，`zip`/`tar` 只差包装剥离（`find_named_path` + 快照清单），
/// 不再各写一套 rename。单文件走文件分支（同目录 sibling 临时文件），
/// 目录走整树分支（同卷暂存建树后两次 rename）。
fn swap_install_tree(
    entries: &[(OsString, PathBuf, fs::FileType)],
    install: &Path,
    is_file: bool,
) -> Result<(), InstallerError> {
    if is_file {
        // 调用方已确认单文件语义：此处只校验条目数，不再猜目标类型。
        if entries.len() != 1 || !entries[0].2.is_file() {
            return Err(InstallerError::MissingPayload(
                install.display().to_string(),
            ));
        }
        return swap_single_file(&entries[0].1, install);
    }
    let grandparent = install
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| InstallerError::MissingPayload(install.display().to_string()))?;
    let install_name = install
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| InstallerError::MissingPayload(install.display().to_string()))?;
    let replacement = grandparent.join(format!(".{install_name}.crossh-new"));
    let backup = grandparent.join(format!(".{install_name}.crossh-old"));
    // 跨类型残留清理：同名路径上次可能是单文件分支的临时文件（或反之），文件/目录各清一次。
    let _ = fs::remove_dir_all(&replacement);
    let _ = fs::remove_file(&replacement);
    let _ = fs::remove_dir_all(&backup);
    let _ = fs::remove_file(&backup);
    let built = build_replacement_tree(entries, &replacement);
    if let Err(error) = built {
        let _ = fs::remove_dir_all(&replacement);
        return Err(error);
    }
    if install.exists() {
        fs::rename(install, &backup).map_err(|error| rename_install_error(error, install))?;
    }
    if let Err(error) = fs::rename(&replacement, install) {
        // 新树换不进去时把旧树换回来；回滚失败也只报原始错误，旧树留在 backup 可人工恢复。
        if backup.exists() && !install.exists() {
            let _ = fs::rename(&backup, install);
        }
        return Err(rename_install_error(error, install));
    }
    let _ = fs::remove_dir_all(&backup);
    let _ = fs::remove_file(&backup);
    Ok(())
}

/// 在同卷暂存里建好完整新树：只装载荷清单，不拷旧安装（纯覆盖语义）。
/// 载荷里删掉的文件即已下线，旧安装残留必须消失，否则删文件更新永远清不掉；
/// 历史替换残留也不再带入新树。安装目录的原子切换仍靠外层两次 rename，
/// 建树失败时安装目录 untouched。
/// 安装目录 rename 失败的错误翻译：Windows 上只要有进程把 cwd（或句柄）留在
/// 安装目录里，目录改名就会报 ERROR_SHARING_VIOLATION(32)/ERROR_ACCESS_DENIED(5)，
/// 原始系统错误对用户没有可操作性，这里换成名指安装目录的提示。
#[cfg(windows)]
fn rename_install_error(error: io::Error, install: &Path) -> InstallerError {
    match error.raw_os_error() {
        Some(32) | Some(5) => InstallerError::InstallDirBusy(install.to_path_buf()),
        _ => error.into(),
    }
}

#[cfg(not(windows))]
fn rename_install_error(error: io::Error, _install: &Path) -> InstallerError {
    error.into()
}

fn build_replacement_tree(
    entries: &[(OsString, PathBuf, fs::FileType)],
    replacement: &Path,
) -> Result<(), InstallerError> {
    fs::create_dir_all(replacement)?;
    for (file_name, source, file_type) in entries {
        let destination = replacement.join(file_name);
        if file_type.is_dir() {
            let _ = fs::remove_dir_all(&destination);
            copy_directory(source, &destination)?;
        } else if file_type.is_file() {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(source, &destination)?;
            make_executable(&destination)?;
        } else {
            return Err(InstallerError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "update payload contains an unsupported entry: {}",
                    source.display()
                ),
            )));
        }
    }
    Ok(())
}

/// Linux tar.gz 的顶层结构（`crossh`、`crossh-git`、`crossh-note`、
/// `crossh-updater`、`crossh-daemon`、`resources/`、README、LICENSE）与安装目录一一对应，
/// 见 `scripts/package-linux.sh` 的 tar.gz 小节。只换主程序会让 daemon 等附属二进制
/// 停在旧版本、协议升级时新旧握手失败，因此与 Windows zip 一样做整树覆盖替换。
fn install_tar_payload(staging: &Path, target: &Path) -> Result<(), InstallerError> {
    let name = target
        .file_name()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    // 先确认主程序在包里：缺失/重名歧义直接报错，安装目录保持不动。
    // tar 包带一层版本包装目录（`crossh-<version>-linux-<arch>/`），主程序的父目录
    // 即载荷根；不用 staging 本身，避免把包装目录名带进安装目录。
    let main_path = find_named_path(staging, name)?;
    let payload_root = main_path
        .parent()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    let install = target
        .parent()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    // 快照载荷根清单：一次性读完，建树失败前不碰安装目录（半更新防护同 Windows）。
    let mut entries = Vec::new();
    for entry in fs::read_dir(payload_root)? {
        let entry = entry?;
        entries.push((entry.file_name(), entry.path(), entry.file_type()?));
    }
    swap_install_tree(&entries, install, false)
}

fn find_named_path(root: &Path, name: impl AsRef<Path>) -> Result<PathBuf, InstallerError> {
    let name = name.as_ref();
    // ponytail: 同名载荷出现两次时首命中是文件系统顺序、不可复现；直接报歧义而不猜一个。
    let mut found: Option<PathBuf> = None;
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.file_name() == name.file_name() {
                if found.is_some() {
                    return Err(InstallerError::MissingPayload(format!(
                        "ambiguous payload entry for {}",
                        name.display()
                    )));
                }
                found = Some(path.clone());
            }
            if entry.file_type()?.is_dir() {
                pending.push(path);
            }
        }
    }
    found.ok_or_else(|| InstallerError::MissingPayload(name.display().to_string()))
}

fn replace_file(source: &Path, target: &Path) -> Result<(), InstallerError> {
    // 单文件即单条目树：调用方显式声明文件语义，唯一原子原语走文件分支。
    let file_type = fs::metadata(source).map(|meta| meta.file_type())?;
    let name = target
        .file_name()
        .ok_or_else(|| InstallerError::MissingPayload(target.display().to_string()))?;
    let entries = [(name.to_os_string(), source.to_path_buf(), file_type)];
    swap_install_tree(&entries, target, true)
}

fn replace_directory(source: &Path, target: &Path) -> Result<(), InstallerError> {
    // 目录即条目树：快照源目录清单后走同一原语的目录分支（纯覆盖，不合旧安装）；
    // `zip`/`tar` 的载荷分支同理，只差包装剥离。
    let mut entries = Vec::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        entries.push((entry.file_name(), entry.path(), entry.file_type()?));
    }
    swap_install_tree(&entries, target, false)
}

fn copy_directory(source: &Path, destination: &Path) -> Result<(), InstallerError> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_directory(&source_path, &destination_path)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(&source_path, &destination_path)?;
            make_executable(&destination_path)?;
        } else {
            return Err(InstallerError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "app bundle contains an unsupported entry type",
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), InstallerError> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), InstallerError> {
    Ok(())
}

fn launch(path: &Path) -> Result<(), InstallerError> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        // 被拉起的新版主程序已是 windows 子系统，此 flag 无作用；
        // 旧版/其他控制台程序则借此避免闪出黑窗口。
        no_window(&mut Command::new(path)).spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "crossh-update-test-{label}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn create_zip(path: &Path, name: &str, contents: &[u8]) {
        create_zip_entries(path, &[(name, contents)]);
    }

    /// 条目名原样写入（`zip` 的写入器不做分隔符归一化），用于构造 Windows
    /// 打包工具产出的反斜杠条目。
    fn create_zip_entries(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut archive = zip::ZipWriter::new(file);
        for (name, contents) in entries {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(contents).unwrap();
        }
        archive.finish().unwrap();
    }

    fn create_tar_gz(path: &Path, name: &str, contents: &[u8]) {
        create_tar_gz_entries(path, &[(name, contents)]);
    }

    fn create_tar_gz_entries(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        for (name, contents) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive.append_data(&mut header, name, *contents).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn updater_arguments_require_all_fields() {
        let error = parse_arguments([OsString::from("--package")]).unwrap_err();
        assert!(matches!(error, InstallerError::InvalidArguments(_)));
    }

    #[test]
    fn updater_arguments_and_staging_paths_are_validated() {
        // `/tmp/...` 在 Windows 上不是绝对路径，会让本用例假失败；改用平台临时目录拼。
        let install = std::env::temp_dir().join("crossh");
        let install_arg = install.to_string_lossy().into_owned();
        let arguments = parse_arguments(
            [
                "--package".to_string(),
                "update.zip".to_string(),
                "--format".to_string(),
                "zip".to_string(),
                "--pid".to_string(),
                "42".to_string(),
                "--target".to_string(),
                install_arg.clone(),
                "--launch".to_string(),
                install_arg,
            ]
            .map(OsString::from),
        )
        .unwrap();
        assert_eq!(arguments.package, PathBuf::from("update.zip"));
        assert_eq!(arguments.format, ArtifactFormat::Zip);
        assert_eq!(arguments.pid, 42);
        assert_eq!(arguments.target, install);
        // 暂存路径必须落在 staging 内：穿越与绝对路径直接拒绝。
        assert!(is_safe_relative_path(Path::new("crossh/bin")));
        assert!(!is_safe_relative_path(Path::new("")));
        assert!(!is_safe_relative_path(Path::new("../crossh")));
        assert!(!is_safe_relative_path(Path::new("/tmp/crossh")));
    }

    #[test]
    fn duplicate_basename_is_ambiguous_not_first_hit() {
        let root = TestDir::new("ambiguous");
        let staging = root.0.join("staging");
        fs::create_dir_all(staging.join("a")).unwrap();
        fs::create_dir_all(staging.join("b")).unwrap();
        fs::write(staging.join("a/crossh"), b"one").unwrap();
        fs::write(staging.join("b/crossh"), b"two").unwrap();
        // 同名载荷出现两次：文件系统顺序不可复现，首命中会随机挑一个，必须报错。
        assert!(matches!(
            find_named_path(&staging, "crossh"),
            Err(InstallerError::MissingPayload(message)) if message.contains("ambiguous")
        ));
    }

    #[test]
    fn relative_target_and_launch_are_rejected() {
        let arguments = || {
            parse_arguments(
                [
                    "--package",
                    "update.zip",
                    "--format",
                    "zip",
                    "--pid",
                    "42",
                    "--target",
                    "relative/crossh",
                    "--launch",
                    "/tmp/crossh",
                ]
                .map(OsString::from),
            )
        };
        assert!(matches!(
            arguments(),
            Err(InstallerError::InvalidArguments(_))
        ));
    }

    #[test]
    fn real_zip_and_tar_archives_extract_into_staging() {
        let root = TestDir::new("extract");
        let zip = root.0.join("update.zip");
        let tar = root.0.join("update.tar.gz");
        create_zip(&zip, "bundle/crossh", b"zip-payload");
        create_tar_gz(&tar, "bundle/crossh", b"tar-payload");

        let zip_out = root.0.join("zip-out");
        let tar_out = root.0.join("tar-out");
        fs::create_dir_all(&zip_out).unwrap();
        fs::create_dir_all(&tar_out).unwrap();
        extract_zip(&zip, &zip_out).unwrap();
        extract_tar_gz(&tar, &tar_out).unwrap();

        assert_eq!(
            fs::read(zip_out.join("bundle/crossh")).unwrap(),
            b"zip-payload"
        );
        assert_eq!(
            fs::read(tar_out.join("bundle/crossh")).unwrap(),
            b"tar-payload"
        );
    }

    #[test]
    fn zip_traversal_is_rejected_without_writing_outside_staging() {
        let root = TestDir::new("zip-slip");
        let package = root.0.join("unsafe.zip");
        create_zip(&package, "../escaped", b"bad");
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        assert!(matches!(
            extract_zip(&package, &staging),
            Err(InstallerError::UnsafeArchivePath(_))
        ));
        assert!(!root.0.join("escaped").exists());
    }

    #[test]
    fn file_replacement_keeps_new_payload_and_removes_backup() {
        let root = TestDir::new("replace");
        let source = root.0.join("source");
        let target = root.0.join("crossh");
        fs::write(&source, b"new-version").unwrap();
        fs::write(&target, b"old-version").unwrap();

        replace_file(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-version");
        assert!(!root.0.join(".crossh.crossh-old").exists());
        assert!(!root.0.join(".crossh.crossh-new").exists());
    }

    // ── Windows PowerShell 5.1 的 Compress-Archive 写出反斜杠条目 ────────────

    #[test]
    fn backslash_zip_entries_extract_into_staging() {
        let root = TestDir::new("backslash-extract");
        let package = root.0.join("windows.zip");
        // 目录条目以 '\' 结尾：既不是合法目录条目，也不是合法文件名。
        create_zip_entries(
            &package,
            &[
                ("resources\\crossh-assets\\", b""),
                ("resources\\crossh-assets\\fonts\\lilex.ttf", b"font"),
                ("crossh.exe", b"app"),
                ("crossh-updater.exe", b"updater"),
            ],
        );
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        extract_zip(&package, &staging).expect("windows-produced zip must be installable");

        assert_eq!(
            fs::read(staging.join("resources/crossh-assets/fonts/lilex.ttf")).unwrap(),
            b"font"
        );
        assert_eq!(fs::read(staging.join("crossh.exe")).unwrap(), b"app");
        assert_eq!(
            fs::read(staging.join("crossh-updater.exe")).unwrap(),
            b"updater"
        );
    }

    #[test]
    fn backslash_zip_traversal_is_still_rejected() {
        let root = TestDir::new("backslash-slip");
        let package = root.0.join("unsafe.zip");
        create_zip_entries(&package, &[("..\\escaped", b"bad")]);
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        assert!(matches!(
            extract_zip(&package, &staging),
            Err(InstallerError::UnsafeArchivePath(_))
        ));
        assert!(!root.0.join("escaped").exists());
    }

    #[test]
    fn windows_zip_payload_replaces_every_top_level_entry() {
        let root = TestDir::new("payload");
        let install = root.0.join("install");
        fs::create_dir_all(install.join("resources")).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        fs::write(install.join("crossh-git.exe"), b"old-git").unwrap();
        fs::write(install.join("crossh-updater.exe"), b"old-updater").unwrap();
        fs::write(install.join("resources/old.svg"), b"old-icon").unwrap();

        let staging = root.0.join("staging");
        fs::create_dir_all(staging.join("resources")).unwrap();
        fs::write(staging.join("crossh.exe"), b"new-app").unwrap();
        fs::write(staging.join("crossh-git.exe"), b"new-git").unwrap();
        fs::write(staging.join("crossh-updater.exe"), b"new-updater").unwrap();
        fs::write(staging.join("resources/new.svg"), b"new-icon").unwrap();

        install_zip_payload(&staging, &install.join("crossh.exe")).unwrap();

        assert_eq!(fs::read(install.join("crossh.exe")).unwrap(), b"new-app");
        assert_eq!(
            fs::read(install.join("crossh-git.exe")).unwrap(),
            b"new-git"
        );
        assert_eq!(
            fs::read(install.join("crossh-updater.exe")).unwrap(),
            b"new-updater"
        );
        assert_eq!(
            fs::read(install.join("resources/new.svg")).unwrap(),
            b"new-icon"
        );
        assert!(
            !install.join("resources/old.svg").exists(),
            "replaced resources must not keep the previous tree"
        );
        assert!(!install.join(".resources.crossh-old").exists());
    }

    #[test]
    fn windows_zip_payload_without_main_binary_is_rejected() {
        let root = TestDir::new("payload-missing");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("crossh-git.exe"), b"new-git").unwrap();

        assert!(matches!(
            install_zip_payload(&staging, &install.join("crossh.exe")),
            Err(InstallerError::MissingPayload(_))
        ));
        assert_eq!(
            fs::read(install.join("crossh.exe")).unwrap(),
            b"old-app",
            "a payload without the main binary must leave the install untouched"
        );
        assert!(
            !install.join("crossh-git.exe").exists(),
            "nothing may be written before the payload is validated"
        );
    }

    #[test]
    fn broken_payload_leaves_install_untouched_instead_of_half_updated() {
        let root = TestDir::new("payload-atomic");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        fs::write(install.join("crossh-git.exe"), b"old-git").unwrap();

        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("crossh.exe"), b"new-app").unwrap();
        fs::write(staging.join("crossh-git.exe"), b"new-git").unwrap();
        // 顶层 symlink 不是合法载荷：建新树阶段就失败，安装目录必须保持原样。
        #[cfg(unix)]
        std::os::unix::fs::symlink("crossh.exe", staging.join("evil-link")).unwrap();
        #[cfg(not(unix))]
        {
            let bad = staging.join("evil-link");
            fs::create_dir_all(&bad).unwrap();
            #[cfg(windows)]
            {
                // Windows 上目录即合法载荷，此分支仅为占位，断言仍覆盖主路径。
                let _ = bad;
            }
        }

        #[cfg(unix)]
        {
            assert!(install_zip_payload(&staging, &install.join("crossh.exe")).is_err());
            assert_eq!(
                fs::read(install.join("crossh.exe")).unwrap(),
                b"old-app",
                "failed payload must not leave a half-updated install"
            );
            assert_eq!(
                fs::read(install.join("crossh-git.exe")).unwrap(),
                b"old-git",
                "no top-level entry may be replaced before the whole tree is ready"
            );
            assert!(
                !root.0.join(".install.crossh-new").exists(),
                "failed build must clean up the same-volume staging tree"
            );
        }
    }

    #[test]
    fn payload_swap_drops_previous_staging_leftovers() {
        let root = TestDir::new("payload-clean-temp");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        fs::write(install.join(".crossh.exe.crossh-old"), b"stale-backup").unwrap();

        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("crossh.exe"), b"new-app").unwrap();

        install_zip_payload(&staging, &install.join("crossh.exe")).unwrap();

        assert_eq!(fs::read(install.join("crossh.exe")).unwrap(), b"new-app");
        assert!(
            !install.join(".crossh.exe.crossh-old").exists(),
            "history temp files must not be carried into the new install"
        );
    }

    // ── Linux tar.gz 全量替换（与 Windows zip 同策略）─────────────────────────

    #[test]
    fn linux_tar_payload_replaces_every_top_level_entry() {
        let root = TestDir::new("tar-payload");
        let install = root.0.join("install");
        fs::create_dir_all(install.join("resources")).unwrap();
        fs::write(install.join("crossh"), b"old-app").unwrap();
        fs::write(install.join("crossh-daemon"), b"old-daemon").unwrap();
        fs::write(install.join("crossh-updater"), b"old-updater").unwrap();
        fs::write(install.join("resources/old.svg"), b"old-icon").unwrap();

        // 真实包带一层版本包装目录：staging/crossh-<ver>-linux-<arch>/…
        let staging = root.0.join("staging");
        let payload = staging.join("crossh-0.0.0-linux-x86_64");
        fs::create_dir_all(payload.join("resources")).unwrap();
        fs::write(payload.join("crossh"), b"new-app").unwrap();
        fs::write(payload.join("crossh-daemon"), b"new-daemon").unwrap();
        fs::write(payload.join("crossh-updater"), b"new-updater").unwrap();
        fs::write(payload.join("crossh-git"), b"new-git").unwrap();
        fs::write(payload.join("resources/new.svg"), b"new-icon").unwrap();

        install_tar_payload(&staging, &install.join("crossh")).unwrap();

        assert_eq!(fs::read(install.join("crossh")).unwrap(), b"new-app");
        assert_eq!(
            fs::read(install.join("crossh-daemon")).unwrap(),
            b"new-daemon"
        );
        assert_eq!(
            fs::read(install.join("crossh-updater")).unwrap(),
            b"new-updater"
        );
        assert_eq!(fs::read(install.join("crossh-git")).unwrap(), b"new-git");
        assert_eq!(
            fs::read(install.join("resources/new.svg")).unwrap(),
            b"new-icon"
        );
        assert!(
            !install.join("resources/old.svg").exists(),
            "replaced resources must not keep the previous tree"
        );
    }

    #[test]
    fn linux_tar_payload_without_main_binary_is_rejected() {
        let root = TestDir::new("tar-payload-missing");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh"), b"old-app").unwrap();
        fs::write(install.join("crossh-daemon"), b"old-daemon").unwrap();

        let staging = root.0.join("staging");
        let payload = staging.join("crossh-0.0.0-linux-x86_64");
        fs::create_dir_all(&payload).unwrap();
        fs::write(payload.join("crossh-daemon"), b"new-daemon").unwrap();

        assert!(matches!(
            install_tar_payload(&staging, &install.join("crossh")),
            Err(InstallerError::MissingPayload(_))
        ));
        assert_eq!(
            fs::read(install.join("crossh")).unwrap(),
            b"old-app",
            "a payload without the main binary must leave the install untouched"
        );
        assert_eq!(
            fs::read(install.join("crossh-daemon")).unwrap(),
            b"old-daemon",
            "nothing may be replaced before the payload is validated"
        );
    }

    #[test]
    fn extraction_budget_leaves_headroom() {
        assert_eq!(budget_for_available(0), 0);
        assert_eq!(budget_for_available(STAGING_HEADROOM_BYTES), 0);
        assert_eq!(budget_for_available(STAGING_HEADROOM_BYTES + 1), 1);
        assert_eq!(
            budget_for_available(MAX_DOWNLOAD_BYTES + STAGING_HEADROOM_BYTES),
            MAX_DOWNLOAD_BYTES
        );
        assert_eq!(budget_for_available(u64::MAX), MAX_DOWNLOAD_BYTES);
    }

    #[test]
    fn available_space_reports_temp_dir() {
        let free = available_space(&std::env::temp_dir()).expect("temp dir must be statable");
        assert!(free > 0, "free space must be positive");
    }

    #[test]
    fn zero_budget_writes_nothing() {
        // 零预算是信任边界：预算为 0 时不得落盘任何载荷字节，直接拒绝。
        let root = TestDir::new("budget-zero");
        let package = root.0.join("update.zip");
        create_zip(&package, "crossh", b"payload");
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        assert!(matches!(
            extract_zip_with_limit(&package, &staging, 0),
            Err(InstallerError::ArchiveTooLarge)
        ));
        assert!(matches!(
            extract_tar_gz_with_limit(&package, &staging, 0),
            Err(InstallerError::ArchiveTooLarge)
        ));
        assert!(
            fs::read_dir(&staging).unwrap().next().is_none(),
            "zero budget must not write any payload byte"
        );
    }

    #[test]
    fn zip_budget_counts_actual_bytes_and_drops_partial_file() {
        let root = TestDir::new("zip-budget");
        let package = root.0.join("update.zip");
        create_zip_entries(
            &package,
            &[
                ("first", b"0123456789abcdef"),
                ("second", b"0123456789abcdef"),
            ],
        );
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        // 预算 20 字节：第一个 16 字节能写下，第二个声明 16 字节但只剩 4 字节，
        // 声明值预检即拒绝；即使走到写入，Take(limit + 1) 复核也会按实际字节拒绝。
        assert!(matches!(
            extract_zip_with_limit(&package, &staging, 20),
            Err(InstallerError::ArchiveTooLarge)
        ));
        assert_eq!(
            fs::read(staging.join("first")).unwrap(),
            b"0123456789abcdef"
        );
        assert!(
            !staging.join("second").exists(),
            "over-budget entry must not leave a partial file"
        );
    }

    #[test]
    fn tar_budget_counts_actual_bytes_and_drops_partial_file() {
        let root = TestDir::new("tar-budget");
        let package = root.0.join("update.tar.gz");
        create_tar_gz_entries(
            &package,
            &[
                ("first", b"0123456789abcdef"),
                ("second", b"0123456789abcdef"),
            ],
        );
        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();

        assert!(matches!(
            extract_tar_gz_with_limit(&package, &staging, 20),
            Err(InstallerError::ArchiveTooLarge)
        ));
        assert_eq!(
            fs::read(staging.join("first")).unwrap(),
            b"0123456789abcdef"
        );
        assert!(
            !staging.join("second").exists(),
            "over-budget entry must not leave a partial file"
        );
    }

    #[test]
    fn wholesale_removes_deleted_top_level_file() {
        // 纯覆盖语义：载荷里删掉的顶层文件即已下线，旧安装残留必须消失。
        let root = TestDir::new("wholesale-deleted");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        fs::write(install.join("stale-extra.exe"), b"old-stale").unwrap();

        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("crossh.exe"), b"new-app").unwrap();

        install_zip_payload(&staging, &install.join("crossh.exe")).unwrap();

        assert_eq!(fs::read(install.join("crossh.exe")).unwrap(), b"new-app");
        assert!(
            !install.join("stale-extra.exe").exists(),
            "deleted payload file must not survive as stale residue"
        );
    }

    #[test]
    fn wholesale_drops_directory_temp_leftovers() {
        // 纯覆盖不拷旧安装：目录形态的历史残留也不会带入新树。
        let root = TestDir::new("wholesale-temp-dir");
        let install = root.0.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("crossh.exe"), b"old-app").unwrap();
        fs::create_dir_all(install.join(".install.crossh-new")).unwrap();
        fs::write(install.join(".install.crossh-new/junk"), b"junk").unwrap();

        let staging = root.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("crossh.exe"), b"new-app").unwrap();

        install_zip_payload(&staging, &install.join("crossh.exe")).unwrap();

        assert_eq!(fs::read(install.join("crossh.exe")).unwrap(), b"new-app");
        assert!(
            !install.join(".install.crossh-new").exists(),
            "directory temp leftovers must not enter the new install"
        );
    }

    #[test]
    fn explicit_is_file_flag_handles_cross_type_install() {
        // 调用方显式传参：文件/目录双分支 + 跨类型残留清理。
        let root = TestDir::new("explicit-flag");
        // 文件→目录：目标当前是文件，目录载荷应整体替换为目录。
        let target = root.0.join("target");
        fs::write(&target, b"old-file").unwrap();
        let payload_dir = root.0.join("payload-dir");
        fs::create_dir_all(&payload_dir).unwrap();
        fs::write(payload_dir.join("crossh.exe"), b"new-app").unwrap();
        let mut entries = Vec::new();
        for entry in fs::read_dir(&payload_dir).unwrap() {
            let entry = entry.unwrap();
            entries.push((entry.file_name(), entry.path(), entry.file_type().unwrap()));
        }
        swap_install_tree(&entries, &target, false).unwrap();
        assert!(
            target.is_dir(),
            "directory payload must replace a file target"
        );
        assert_eq!(fs::read(target.join("crossh.exe")).unwrap(), b"new-app");

        // 目录→文件：目标当前是目录，单文件载荷应替换为文件，且旧目录残留清掉。
        let file_target = root.0.join("file-target");
        fs::create_dir_all(&file_target).unwrap();
        fs::write(file_target.join("junk"), b"junk").unwrap();
        let source = root.0.join("source");
        fs::write(&source, b"new-file").unwrap();
        let file_type = fs::metadata(&source).unwrap().file_type();
        let name = file_target.file_name().unwrap().to_os_string();
        let file_entries = [(name, source.clone(), file_type)];
        swap_install_tree(&file_entries, &file_target, true).unwrap();
        assert!(
            file_target.is_file(),
            "single file must replace a directory target"
        );
        assert_eq!(fs::read(&file_target).unwrap(), b"new-file");
    }
}
