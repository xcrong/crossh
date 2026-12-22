//! Crossh self-update feature: state, settings, and user actions.

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use gpui::{App, Context, PromptButton, PromptLevel, Task, Window};
use serde::{Deserialize, Serialize};

use crate::app::bootstrap::runtime;
use crossh_update::{
    DEFAULT_MANIFEST_URL, UpdateCandidate, UpdateError, UpdateTarget, current_version,
    download_artifact_with_progress, fetch_manifest, spawn_updater, take_update_result,
};
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct UpdateSettings {
    #[serde(default = "default_check_on_startup")]
    pub(crate) check_on_startup: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_on_startup: true,
        }
    }
}

fn default_check_on_startup() -> bool {
    true
}

#[derive(Clone, Debug)]
pub(crate) enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateCandidate),
    Downloading {
        candidate: UpdateCandidate,
        downloaded: u64,
        total: u64,
    },
    Ready {
        candidate: UpdateCandidate,
        package: PathBuf,
    },
    Failed(UpdateFailure),
}

/// 更新失败的分类：状态只存分类与可选的技术细节，展示时再按当前语言
/// 解析文案（存成品英文串会让中文 UI 漏出原文，且语言切换后不刷新）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UpdateFailure {
    /// 上次安装结果未带具体原因。
    Unknown,
    /// 当前平台不在更新目标之列。
    Platform,
    /// 当前版本号不可解析（构建期常量，正常不可达）。
    Semver,
    /// tokio 任务本身失败（panic/取消），细节仅供设置页排查。
    Task(String),
    /// 尚未下载可安装的更新包就触发了安装。
    NoPackage,
    /// `crossh-update` 的错误链原文，仅供设置页排查。
    Detail(String),
}

impl UpdateFailure {
    /// 分类对应的本地化键（不含技术细节）。
    pub(crate) fn message_key(&self) -> &'static str {
        match self {
            Self::Unknown | Self::Detail(_) => "settings.updates_failed_unknown",
            Self::Platform => "settings.updates_failed_platform",
            Self::Semver => "settings.updates_failed_semver",
            Self::Task(_) => "settings.updates_failed_task",
            Self::NoPackage => "settings.updates_failed_no_package",
        }
    }

    /// 技术细节原文（仅 `Task`/`Detail` 携带）。
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::Task(detail) | Self::Detail(detail) => Some(detail),
            Self::Unknown | Self::Platform | Self::Semver | Self::NoPackage => None,
        }
    }

    /// 状态栏提示：只给分类文案，不把英文错误链漏进中文 UI。
    pub(crate) fn summary(&self) -> String {
        crossh_core::i18n::text(self.message_key())
    }

    /// 设置页明细行：在分类文案下附技术细节（有的话），方便报障时对照。
    pub(crate) fn summary_with_detail(&self) -> String {
        match self.detail().filter(|detail| !detail.is_empty()) {
            Some(detail) => rust_i18n::t!("settings.updates_failed", error = detail).to_string(),
            None => self.summary(),
        }
    }
}

pub(crate) struct UpdateController {
    settings: UpdateSettings,
    status: UpdateStatus,
    task: Option<Task<()>>,
    startup_check_pending: bool,
    /// 下载完成时与 daemon 沟通的结果：安装确认框据此说明会话去向。
    daemon_impact: DaemonUpdateImpact,
}

/// 更新对运行中会话的影响（安装前与 daemon 沟通得出）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DaemonUpdateImpact {
    /// 拿不准（当前 daemon 与本版本兼容，但新版协议可能 +1；或探不通）：
    /// 按保守文案提示，不做任何承诺。
    Unknown,
    /// 没有 daemon 在跑：没有会话可丢。
    NoDaemon,
    /// daemon 协议已与本版本不兼容：新版只会更严，必定停掉旧 daemon。
    SessionsEnd,
}

/// 探测结果 → 更新影响（纯逻辑，便于单测）。
///
/// **不得**用当前客户端的 `PROTOCOL_VERSION` 断言"新版会保留会话"：协议只增不减，
/// 本次更新可能把协议 +1，那时新版启动会停掉旧 daemon、会话全灭。探测拿不到
/// 新版的协议版本，所以 `Ready` 只能落 `Unknown`。
fn impact_of(state: &crossh_session::DaemonState) -> DaemonUpdateImpact {
    match state {
        crossh_session::DaemonState::Incompatible { .. } => DaemonUpdateImpact::SessionsEnd,
        // `Absent` 含"无端口文件"与"探不通"两种，前者由调用方先判掉；
        // 走到这里的 `Absent` 一律按拿不准处理。
        crossh_session::DaemonState::Ready(_) | crossh_session::DaemonState::Absent { .. } => {
            DaemonUpdateImpact::Unknown
        }
    }
}

/// 安装前探测 daemon：新版启动时 `ensure_daemon` 会停掉协议不兼容的旧 daemon，
/// 这一步必须提前告诉用户，而不是等重启后才发现会话没了。
async fn probe_daemon_impact() -> DaemonUpdateImpact {
    // 无端口文件 = 没有 daemon 在跑（`probe_daemon` 的 `Absent` 把它和"探不通"
    // 合并了，所以先自己判一次）。
    if crossh_session::instance::read_daemon_addr().is_none() {
        return DaemonUpdateImpact::NoDaemon;
    }
    impact_of(&crossh_session::probe_daemon().await)
}

impl UpdateController {
    pub(crate) fn new(settings: UpdateSettings) -> Self {
        // 上次安装（updater 子进程）失败时，把结果带到本次启动的状态里，
        // 否则失败被 null 掉的 stdout/stderr 吞掉，用户看到的是「应用
        // 重启成了旧版本」而没有任何说明。有失败结果时跳过自动检查，
        // 优先展示失败原因，避免立刻被「检查中…」覆盖。
        let (status, startup_check_pending) = match take_update_result() {
            Some(result) if !result.success => (
                UpdateStatus::Failed(match result.error {
                    Some(detail) => UpdateFailure::Detail(detail),
                    None => UpdateFailure::Unknown,
                }),
                false,
            ),
            _ => (UpdateStatus::Idle, settings.check_on_startup),
        };
        Self {
            settings,
            status,
            task: None,
            startup_check_pending,
            daemon_impact: DaemonUpdateImpact::Unknown,
        }
    }

    pub(crate) fn status(&self) -> &UpdateStatus {
        &self.status
    }

    /// 安装前与 daemon 沟通的结果（供确认框措辞）。
    pub(crate) fn daemon_impact(&self) -> DaemonUpdateImpact {
        self.daemon_impact
    }

    pub(crate) fn set_settings(&mut self, settings: UpdateSettings) {
        if self.settings == settings {
            return;
        }
        if settings.check_on_startup && !self.settings.check_on_startup {
            self.startup_check_pending = true;
        }
        self.settings = settings;
    }

    pub(crate) fn take_startup_check(&mut self) -> bool {
        if self.startup_check_pending {
            self.startup_check_pending = false;
            true
        } else {
            false
        }
    }

    pub(crate) fn start_startup_check(&mut self, cx: &mut Context<Self>) {
        if self.take_startup_check() {
            self.check(cx);
        }
    }

    pub(crate) fn check(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        ) {
            return;
        }
        let Some(target) = UpdateTarget::current() else {
            self.status = UpdateStatus::Failed(UpdateFailure::Platform);
            cx.notify();
            return;
        };
        let Ok(current) = current_version() else {
            self.status = UpdateStatus::Failed(UpdateFailure::Semver);
            cx.notify();
            return;
        };
        let manifest_url = option_env!("CROSSH_UPDATE_MANIFEST_URL")
            .unwrap_or(DEFAULT_MANIFEST_URL)
            .to_owned();
        self.status = UpdateStatus::Checking;
        cx.notify();
        let task = cx.spawn(async move |weak, cx| {
            let result = runtime()
                .spawn(async move {
                    let manifest = fetch_manifest(&manifest_url).await?;
                    manifest
                        .candidate(&current, target)
                        .map_err(UpdateError::from)
                })
                .await;
            let result = match result {
                Ok(Ok(candidate)) => Ok(candidate),
                Ok(Err(error)) => Err(UpdateFailure::Detail(error.describe())),
                Err(error) => Err(UpdateFailure::Task(error.to_string())),
            };
            let _ = weak.update(cx, |this, cx| {
                this.task = None;
                this.status = match result {
                    Ok(Some(candidate)) => UpdateStatus::Available(candidate),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(error) => UpdateStatus::Failed(error),
                };
                cx.notify();
            });
        });
        self.task = Some(task);
    }

    pub(crate) fn download(&mut self, cx: &mut Context<Self>) {
        let UpdateStatus::Available(candidate) = &self.status else {
            return;
        };
        let candidate = candidate.clone();
        let artifact = candidate.artifact.clone();
        let version = candidate.version.to_string();
        let target = candidate.target.key().to_owned();
        let total = artifact.size;
        // tokio 下载任务只写原子计数，GPUI 任务轮询读并 notify；回调不碰 GPUI（AsyncApp 非 Send）。
        // ponytail: 120ms 轮询而非 watch 通道，进度粒度 120ms；觉得卡再换事件驱动。
        let downloaded = Arc::new(AtomicU64::new(0));
        let downloaded_for_task = downloaded.clone();
        self.status = UpdateStatus::Downloading {
            candidate: candidate.clone(),
            downloaded: 0,
            total,
        };
        cx.notify();
        let task = cx.spawn(async move |weak, cx| {
            let join = runtime().spawn(async move {
                download_artifact_with_progress(&artifact, &version, &target, |got, _| {
                    downloaded_for_task.store(got, Ordering::Relaxed);
                })
                .await
            });
            loop {
                if join.is_finished() {
                    break;
                }
                let got = downloaded.load(Ordering::Relaxed);
                // ponytail: 窗口/实体已释放即 abort 下载并结束轮询，
                // 避免关窗后白跑写半包；`join.await` 的取消错误不再回写死实体。
                if weak
                    .update(cx, |this, cx| {
                        if let UpdateStatus::Downloading {
                            downloaded: current,
                            ..
                        } = &mut this.status
                            && *current != got
                        {
                            *current = got;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    join.abort();
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
            let result = match join.await {
                Ok(Ok(package)) => Ok(package),
                Ok(Err(error)) => Err(UpdateFailure::Detail(error.describe())),
                Err(error) => Err(UpdateFailure::Task(error.to_string())),
            };
            // 包已就绪：顺手跟 daemon 对一下协议，确认框才能说清会话去向。
            let daemon_impact = runtime()
                .spawn(probe_daemon_impact())
                .await
                .unwrap_or(DaemonUpdateImpact::Unknown);
            let _ = weak.update(cx, |this, cx| {
                this.task = None;
                this.daemon_impact = daemon_impact;
                this.status = match result {
                    Ok(package) => UpdateStatus::Ready { candidate, package },
                    Err(error) => UpdateStatus::Failed(error),
                };
                cx.notify();
            });
        });
        self.task = Some(task);
    }

    pub(crate) fn install(&mut self) -> Result<(), UpdateFailure> {
        let UpdateStatus::Ready { candidate, package } = &self.status else {
            return Err(UpdateFailure::NoPackage);
        };
        spawn_updater(package, candidate.artifact.format)
            .map_err(|error| UpdateFailure::Detail(error.to_string()))?;
        log::info!(
            "starting updater for Crossh {} from {}",
            candidate.version,
            package.display()
        );
        Ok(())
    }

    pub(crate) fn set_failed(&mut self, error: UpdateFailure) {
        self.status = UpdateStatus::Failed(error);
    }
}

/// 安装更新确认框：安装即退出应用，与标签关闭确认共用同一个原生 prompt。
/// 文案按 `impact` 分流：会话是保留还是全灭，取决于 daemon 协议是否兼容。
pub(crate) fn prompt_install_update(
    window: &mut Window,
    cx: &mut App,
    impact: DaemonUpdateImpact,
) -> Task<Result<usize, ()>> {
    let answers = [
        PromptButton::ok(crossh_core::i18n::text("update_install.confirm")),
        PromptButton::cancel(crossh_core::i18n::text("update_install.cancel")),
    ];
    let title = crossh_core::i18n::text("update_install.title");
    let message = crossh_core::i18n::text(match impact {
        DaemonUpdateImpact::NoDaemon => "update_install.message_no_daemon",
        DaemonUpdateImpact::SessionsEnd => "update_install.message_incompatible",
        DaemonUpdateImpact::Unknown => "update_install.message",
    });
    let answer = window.prompt(PromptLevel::Warning, &title, Some(&message), &answers, cx);
    // prompt 的 receiver 类型属 futures、gpui 未再导出：包一层 Task 让调用方只 await 结果。
    cx.spawn(async move |_cx| match answer.await {
        Ok(index) => Ok(index),
        Err(_) => Err(()),
    })
}

/// 用户主动发起的更新动作：异步结果落地后补一次提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateNoticeKind {
    /// 点击检查：落地为「已是最新」时提示。
    UpToDate,
    /// 点击下载：下载完成时提示可以重启安装。
    Downloaded,
}

/// 等待中的提示槽位。
///
/// 检查与下载都是异步的：点击只发起请求，结果稍后由 [`UpdateController`]
/// 落地。自动检查（启动时、菜单）不经过这里，避免每次启动都弹提示。
/// 同一时刻至多一个等待项（点击是串行的，后一次覆盖前一次）。
#[derive(Debug, Default)]
pub(crate) struct UpdateNotice {
    pending: Option<UpdateNoticeKind>,
}

impl UpdateNotice {
    /// 用户发起一次检查 / 下载，等结果落地。
    pub(crate) fn request(&mut self, kind: UpdateNoticeKind) {
        self.pending = Some(kind);
    }

    /// 用最新状态结算等待中的提示；返回应补哪条提示（无则 `None`）。
    pub(crate) fn resolve(&mut self, status: &UpdateStatus) -> Option<UpdateNoticeKind> {
        let kind = self.pending?;
        let landed = match (kind, status) {
            // 结果尚未落地（仍在检查 / 下载），继续等待。
            (UpdateNoticeKind::UpToDate, UpdateStatus::Checking)
            | (UpdateNoticeKind::Downloaded, UpdateStatus::Downloading { .. }) => return None,
            // 落地成用户等待的那个结果：提示一次。
            (UpdateNoticeKind::UpToDate, UpdateStatus::UpToDate)
            | (UpdateNoticeKind::Downloaded, UpdateStatus::Ready { .. }) => true,
            // 其它结果（发现新版本 / 失败）：指示器图标已表达状态，不再补 toast。
            _ => false,
        };
        self.pending = None;
        landed.then_some(kind)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use semver::Version;

    use super::{
        DaemonUpdateImpact, UpdateCandidate, UpdateFailure, UpdateNotice, UpdateNoticeKind,
        UpdateStatus, UpdateTarget, impact_of,
    };
    use crossh_session::{DaemonState, instance::DaemonAddr};
    use crossh_update::{ArtifactFormat, UpdateArtifact};

    /// 信任边界：探测用的是**当前**客户端的协议版本，绝不能由此断言
    /// “新版会保留会话”——本次更新可能把协议 +1，那时新版会停掉旧 daemon。
    #[test]
    fn ready_daemon_never_promises_surviving_sessions() {
        let ready = DaemonState::Ready(DaemonAddr {
            port: 4242,
            token: "t".to_string(),
        });
        assert_eq!(impact_of(&ready), DaemonUpdateImpact::Unknown);
        assert_ne!(impact_of(&ready), DaemonUpdateImpact::NoDaemon);
        // 探不通（端口文件在但没应答）同样不能承诺。
        assert_eq!(
            impact_of(&DaemonState::Absent { stale: false }),
            DaemonUpdateImpact::Unknown
        );
        // 已经不兼容：新版只会更严，必定停旧 daemon。
        assert_eq!(
            impact_of(&DaemonState::Incompatible {
                message: "protocol version mismatch".to_string()
            }),
            DaemonUpdateImpact::SessionsEnd
        );
    }

    fn candidate() -> UpdateCandidate {
        UpdateCandidate {
            version: Version::new(0, 2, 0),
            notes: String::new(),
            release_url: None,
            artifact: UpdateArtifact {
                url: "https://example.com/crossh.zip".into(),
                filename: "crossh.zip".into(),
                format: ArtifactFormat::Zip,
                sha256: "0".repeat(64),
                size: 1024,
            },
            target: UpdateTarget::MacosAarch64,
        }
    }

    #[test]
    fn notice_fires_once_for_interactive_up_to_date() {
        let mut notice = UpdateNotice::default();
        // 自动检查不经过 request，绝不弹提示。
        assert_eq!(notice.resolve(&UpdateStatus::UpToDate), None);

        notice.request(UpdateNoticeKind::UpToDate);
        // 点击后结果未落地：继续等待。
        assert_eq!(notice.resolve(&UpdateStatus::Checking), None);
        // 落地为已是最新：弹一次。
        assert_eq!(
            notice.resolve(&UpdateStatus::UpToDate),
            Some(UpdateNoticeKind::UpToDate)
        );
        // 同一次请求不重复弹。
        assert_eq!(notice.resolve(&UpdateStatus::UpToDate), None);
    }

    #[test]
    fn notice_fires_once_for_interactive_download() {
        let mut notice = UpdateNotice::default();
        notice.request(UpdateNoticeKind::Downloaded);
        // 下载进度变化不属于落地，继续等待。
        assert_eq!(
            notice.resolve(&UpdateStatus::Downloading {
                candidate: candidate(),
                downloaded: 512,
                total: 1024,
            }),
            None
        );
        // 下载完成：提示可以重启安装。
        assert_eq!(
            notice.resolve(&UpdateStatus::Ready {
                candidate: candidate(),
                package: PathBuf::from("/tmp/crossh.zip"),
            }),
            Some(UpdateNoticeKind::Downloaded)
        );
        assert_eq!(
            notice.resolve(&UpdateStatus::Ready {
                candidate: candidate(),
                package: PathBuf::from("/tmp/crossh.zip"),
            }),
            None
        );
    }

    #[test]
    fn notice_drops_when_interactive_action_finds_update_or_fails() {
        let mut notice = UpdateNotice::default();

        notice.request(UpdateNoticeKind::UpToDate);
        assert_eq!(notice.resolve(&UpdateStatus::Available(candidate())), None);
        assert_eq!(notice.resolve(&UpdateStatus::UpToDate), None);

        notice.request(UpdateNoticeKind::UpToDate);
        assert_eq!(
            notice.resolve(&UpdateStatus::Failed(UpdateFailure::Unknown)),
            None
        );
        assert_eq!(notice.resolve(&UpdateStatus::UpToDate), None);

        notice.request(UpdateNoticeKind::Downloaded);
        assert_eq!(
            notice.resolve(&UpdateStatus::Failed(UpdateFailure::Unknown)),
            None
        );
    }

    #[test]
    fn failure_categories_map_to_keys_and_keep_detail_for_settings() {
        // 每个分类的键唯一（Detail 与 Unknown 同走通用键，细节只进设置页）。
        assert_eq!(
            UpdateFailure::Unknown.message_key(),
            "settings.updates_failed_unknown"
        );
        assert_eq!(
            UpdateFailure::Platform.message_key(),
            "settings.updates_failed_platform"
        );
        assert_eq!(
            UpdateFailure::Semver.message_key(),
            "settings.updates_failed_semver"
        );
        assert_eq!(
            UpdateFailure::Task("x".into()).message_key(),
            "settings.updates_failed_task"
        );
        assert_eq!(
            UpdateFailure::NoPackage.message_key(),
            "settings.updates_failed_no_package"
        );
        assert_eq!(
            UpdateFailure::Detail("x".into()).message_key(),
            "settings.updates_failed_unknown"
        );
        assert_eq!(UpdateFailure::Platform.detail(), None);
        assert_eq!(UpdateFailure::Task("boom".into()).detail(), Some("boom"));
        assert!(
            UpdateFailure::Detail("boom".into())
                .summary_with_detail()
                .contains("boom")
        );
        assert!(!UpdateFailure::Unknown.summary_with_detail().is_empty());
    }

    #[test]
    fn later_action_replaces_the_pending_notice() {
        let mut notice = UpdateNotice::default();
        notice.request(UpdateNoticeKind::UpToDate);
        // 用户改点下载：等待项被替换，检查落地不再补提示。
        notice.request(UpdateNoticeKind::Downloaded);
        assert_eq!(notice.resolve(&UpdateStatus::UpToDate), None);
    }
}
