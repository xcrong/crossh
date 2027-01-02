//! 主窗口远端端口转发监督：按绑定身份/能力对账期望监听任务与状态。
//!
//! 规则与监听与当前活动工作区无关；编辑规则不改变 `RemoteBinding`，因此不会
//! 触发槽位重连。目标身份（host/port/token/fingerprint）任一变化都会换新 job id，
//! 旧任务事件因 id 不在当前任务表而被丢弃。

use std::collections::BTreeMap;
use std::net::SocketAddr;

use crossh_session::handshake::capabilities;
use crossh_session::port_forward::{ForwardEvent, ForwardJob, ForwardPlan};
use crossh_session::remote::{PortForwardRule, RemoteBinding, RemoteConfig};

use super::AppShell;

/// 单条端口转发规则的 GUI 可见状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PortForwardStatus {
    /// 槽位已创建但尚未完成握手，等待能力协商结果。
    WaitingForCapability,
    /// 已握手但远端未协商 `port-forward-v1`。
    Unsupported,
    /// 规则非法（配置诊断展示用，不启动监听）。
    Invalid(String),
    /// 已下发监听任务，等待 `Bound`/`BindFailed`。
    Starting,
    /// 本地监听成功；`last_error` 记录最近一条隧道失败（监听仍保持）。
    Running {
        local_addr: SocketAddr,
        last_error: Option<String>,
    },
    /// 本地监听绑定失败。
    Error(String),
}

/// 当前负责某条规则的任务身份（完整绑定 + 规则），用于事件回填。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForwardJobSpec {
    pub id: u64,
    pub binding: RemoteBinding,
    pub rule: PortForwardRule,
}

/// 槽位能力快照（与 GPUI 解耦，便于纯逻辑测试）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotForwardState {
    pub binding: RemoteBinding,
    pub capability_supported: bool,
    pub handshake_done: bool,
}

/// 一次对账的结果：新任务表、下发给监督器的计划与状态表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReconcileResult {
    pub jobs: Vec<ForwardJobSpec>,
    pub plan: ForwardPlan,
    pub statuses: BTreeMap<(String, PortForwardRule), PortForwardStatus>,
}

fn status_key(spec: &ForwardJobSpec) -> (String, PortForwardRule) {
    (spec.binding.name.clone(), spec.rule.clone())
}

/// 按配置与槽位能力生成期望任务/状态；仅完整 `RemoteBinding`+规则不变时复用 job id。
pub(crate) fn reconcile_forward_plan(
    cfg: &RemoteConfig,
    slots: &[SlotForwardState],
    previous_jobs: &[ForwardJobSpec],
    previous_statuses: &BTreeMap<(String, PortForwardRule), PortForwardStatus>,
    next_id: &mut u64,
) -> ReconcileResult {
    let mut jobs = Vec::new();
    let mut statuses = BTreeMap::new();
    for binding in &cfg.remotes {
        let rules = cfg.forwards_for(&binding.name);
        if rules.is_empty() {
            continue;
        }
        let Some(slot) = slots.iter().find(|slot| slot.binding.name == binding.name) else {
            continue;
        };
        for rule in rules {
            let key = (binding.name.clone(), rule.clone());
            if slot.capability_supported {
                let reused = previous_jobs
                    .iter()
                    .find(|job| job.binding == slot.binding && job.rule == *rule);
                let (id, is_new) = match reused {
                    Some(job) => (job.id, false),
                    None => {
                        let id = *next_id;
                        *next_id = next_id.checked_add(1).unwrap_or(1);
                        (id, true)
                    }
                };
                jobs.push(ForwardJobSpec {
                    id,
                    binding: slot.binding.clone(),
                    rule: rule.clone(),
                });
                let status = if is_new {
                    PortForwardStatus::Starting
                } else {
                    previous_statuses
                        .get(&key)
                        .cloned()
                        .unwrap_or(PortForwardStatus::Starting)
                };
                statuses.insert(key, status);
            } else {
                statuses.insert(
                    key,
                    if slot.handshake_done {
                        PortForwardStatus::Unsupported
                    } else {
                        PortForwardStatus::WaitingForCapability
                    },
                );
            }
        }
    }
    let plan = ForwardPlan {
        jobs: jobs
            .iter()
            .map(|spec| ForwardJob {
                id: spec.id,
                addr: spec.binding.addr(),
                rule: spec.rule.clone(),
            })
            .collect(),
    };
    ReconcileResult {
        jobs,
        plan,
        statuses,
    }
}

/// 应用监督器事件：只接受当前任务表里的 job id，旧目标事件直接丢弃。
pub(crate) fn apply_forward_event(
    jobs: &[ForwardJobSpec],
    statuses: &mut BTreeMap<(String, PortForwardRule), PortForwardStatus>,
    event: ForwardEvent,
) -> bool {
    match event {
        ForwardEvent::Bound { job_id, local_addr } => {
            let Some(spec) = jobs.iter().find(|job| job.id == job_id) else {
                return false;
            };
            statuses.insert(
                status_key(spec),
                PortForwardStatus::Running {
                    local_addr,
                    last_error: None,
                },
            );
            true
        }
        ForwardEvent::BindFailed { job_id, message } => {
            let Some(spec) = jobs.iter().find(|job| job.id == job_id) else {
                return false;
            };
            statuses.insert(status_key(spec), PortForwardStatus::Error(message));
            true
        }
        ForwardEvent::TunnelFailed { job_id, message } => {
            let Some(spec) = jobs.iter().find(|job| job.id == job_id) else {
                return false;
            };
            let key = status_key(spec);
            let status = statuses.entry(key).or_insert(PortForwardStatus::Starting);
            match status {
                PortForwardStatus::Running { last_error, .. } => *last_error = Some(message),
                other => *other = PortForwardStatus::Error(message),
            }
            true
        }
        ForwardEvent::Stopped { .. } => false,
    }
}

/// 端口转发后台运行时句柄，直接填入 `AppShell` 字段。
pub(crate) struct ForwardRuntime {
    pub(crate) plan_tx: Option<tokio::sync::mpsc::UnboundedSender<ForwardPlan>>,
    pub(crate) supervisor: Option<tokio::task::JoinHandle<()>>,
    pub(crate) event_task: Option<gpui::Task<()>>,
}

/// 创建监督器/事件任务与计划通道。
pub(crate) fn spawn_forward_runtime(cx: &mut gpui::Context<AppShell>) -> ForwardRuntime {
    let (plan_tx, plan_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let supervisor = crate::app::bootstrap::runtime().spawn(async move {
        crossh_session::port_forward::run_supervisor(plan_rx, event_tx).await;
    });
    let event_task = cx.spawn(async move |weak, cx| {
        while let Some(event) = event_rx.recv().await {
            if weak
                .update(cx, |this, cx| {
                    if this.handle_port_forward_event(event) {
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        }
    });
    ForwardRuntime {
        plan_tx: Some(plan_tx),
        supervisor: Some(supervisor),
        event_task: Some(event_task),
    }
}

impl AppShell {
    /// 按当前配置与各槽位握手能力对账监听任务与状态（与活动工作区无关）。
    pub(crate) fn reconcile_port_forwards(&mut self, cx: &mut gpui::Context<Self>) {
        let cfg = crossh_session::remote::load_config().unwrap_or_default();
        let slots: Vec<SlotForwardState> = self
            .workspaces
            .iter()
            .filter_map(|slot| {
                slot.binding.as_ref().map(|binding| SlotForwardState {
                    binding: binding.clone(),
                    capability_supported: slot
                        .capabilities
                        .iter()
                        .any(|cap| cap == capabilities::PORT_FORWARD_V1),
                    handshake_done: slot.connection.is_some() || !slot.capabilities.is_empty(),
                })
            })
            .collect();
        let result = reconcile_forward_plan(
            &cfg,
            &slots,
            &self.forward_jobs,
            &self.port_forward_status,
            &mut self.forward_next_id,
        );
        let changed =
            result.jobs != self.forward_jobs || result.statuses != self.port_forward_status;
        self.forward_jobs = result.jobs;
        self.port_forward_status = result.statuses;
        if let Some(tx) = &self.forward_plan_tx
            && tx.send(result.plan).is_err()
        {
            log::warn!("port forward supervisor channel closed");
        }
        if changed {
            cx.notify();
        }
    }

    /// 监督器事件回主线程后回填状态；返回状态是否变化。
    pub(crate) fn handle_port_forward_event(&mut self, event: ForwardEvent) -> bool {
        apply_forward_event(&self.forward_jobs, &mut self.port_forward_status, event)
    }

    /// 退出/关窗时下发空计划，停止全部本地监听。
    pub(crate) fn stop_port_forwards(&mut self) {
        if let Some(tx) = &self.forward_plan_tx {
            let _ = tx.send(ForwardPlan::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(name: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: "f".repeat(64),
            token: "t".repeat(64),
        }
    }

    fn rule(local_port: u16, remote_port: u16) -> PortForwardRule {
        PortForwardRule {
            local_port,
            remote_port,
        }
    }

    fn config_with(binding: &RemoteBinding, rules: &[PortForwardRule]) -> RemoteConfig {
        let mut cfg = RemoteConfig::default();
        cfg.add(binding.clone());
        for rule in rules {
            cfg.add_port_forward(&binding.name, rule.clone()).unwrap();
        }
        cfg
    }

    fn slot(binding: &RemoteBinding, supported: bool, handshake_done: bool) -> SlotForwardState {
        SlotForwardState {
            binding: binding.clone(),
            capability_supported: supported,
            handshake_done,
        }
    }

    fn reconcile(
        cfg: &RemoteConfig,
        slots: &[SlotForwardState],
        prev_jobs: &[ForwardJobSpec],
        prev_status: &BTreeMap<(String, PortForwardRule), PortForwardStatus>,
        next_id: &mut u64,
    ) -> ReconcileResult {
        reconcile_forward_plan(cfg, slots, prev_jobs, prev_status, next_id)
    }

    #[test]
    fn waits_for_handshake_then_requires_capability() {
        let mac = binding("mac");
        let cfg = config_with(&mac, &[rule(3417, 3417)]);
        let mut next_id = 1;
        let waiting = reconcile(
            &cfg,
            &[slot(&mac, false, false)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        assert!(waiting.plan.jobs.is_empty());
        assert_eq!(
            waiting.statuses.values().next(),
            Some(&PortForwardStatus::WaitingForCapability)
        );

        let unsupported = reconcile(
            &cfg,
            &[slot(&mac, false, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        assert!(unsupported.plan.jobs.is_empty());
        assert_eq!(
            unsupported.statuses.values().next(),
            Some(&PortForwardStatus::Unsupported)
        );

        let supported = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        assert_eq!(supported.jobs.len(), 1);
        assert_eq!(supported.jobs[0].id, 1);
        assert_eq!(supported.plan.jobs[0].addr, mac.addr());
        assert_eq!(
            supported.statuses.values().next(),
            Some(&PortForwardStatus::Starting)
        );

        // 同一完整绑定与规则复用 job id 与已到达状态（不重启监听）。
        let local_addr = SocketAddr::from(([127, 0, 0, 1], 3417));
        let mut statuses = supported.statuses.clone();
        assert!(apply_forward_event(
            &supported.jobs,
            &mut statuses,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr,
            }
        ));
        let again = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &supported.jobs,
            &statuses,
            &mut next_id,
        );
        assert_eq!(again.jobs, supported.jobs);
        assert_eq!(again.jobs[0].id, 1);
        assert_eq!(
            again.statuses.values().next(),
            Some(&PortForwardStatus::Running {
                local_addr,
                last_error: None,
            })
        );
        assert_eq!(next_id, 2);
    }

    #[test]
    fn identity_change_stops_old_target_and_ignores_stale_events() {
        let old = binding("mac");
        let cfg = config_with(&old, &[rule(3417, 3417)]);
        let mut next_id = 1;
        let initial = reconcile(
            &cfg,
            &[slot(&old, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        let mut statuses = initial.statuses.clone();
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
            },
        );

        for mutate in [0usize, 1, 2, 3] {
            let mut changed = old.clone();
            match mutate {
                0 => changed.host = "192.168.0.102".into(),
                1 => changed.port = 42732,
                2 => changed.fingerprint = "e".repeat(64),
                _ => changed.token = "n".repeat(64),
            }
            let slots = [slot(&changed, true, true)];
            let next = reconcile(&cfg, &slots, &initial.jobs, &statuses, &mut next_id);
            assert_ne!(next.jobs[0].id, 1);
            assert_eq!(next.plan.jobs[0].addr, changed.addr());
            assert_eq!(
                next.statuses.values().next(),
                Some(&PortForwardStatus::Starting)
            );
            let mut after = next.statuses.clone();
            // 旧任务事件不能污染新目标状态。
            assert!(!apply_forward_event(
                &next.jobs,
                &mut after,
                ForwardEvent::Bound {
                    job_id: 1,
                    local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
                }
            ));
            assert!(apply_forward_event(
                &next.jobs,
                &mut after,
                ForwardEvent::TunnelFailed {
                    job_id: next.jobs[0].id,
                    message: "old tunnel".into(),
                }
            ));
            assert!(matches!(
                after.values().next(),
                Some(PortForwardStatus::Error(message)) if message == "old tunnel"
            ));
        }
    }

    #[test]
    fn rule_edits_preserve_binding_and_reconcile_other_jobs() {
        let mac = binding("mac");
        let mut cfg = config_with(&mac, &[rule(3417, 3417)]);
        let binding_before = cfg.find("mac").cloned();
        let mut next_id = 1;
        let initial = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        let mut statuses = initial.statuses.clone();
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
            },
        );
        cfg.add_port_forward("mac", rule(3418, 3000)).unwrap();
        assert_eq!(cfg.find("mac"), binding_before.as_ref());
        let next = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &initial.jobs,
            &statuses,
            &mut next_id,
        );
        assert_eq!(next.jobs.len(), 2);
        assert_eq!(next.jobs[0].id, 1);
        assert_eq!(next.jobs[1].id, 2);
        assert_eq!(
            next.statuses.get(&("mac".into(), rule(3417, 3417))),
            Some(&PortForwardStatus::Running {
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
                last_error: None,
            })
        );
        assert_eq!(
            next.statuses.get(&("mac".into(), rule(3418, 3000))),
            Some(&PortForwardStatus::Starting)
        );

        // 切换活动工作区（active 改变）不影响转发任务。
        cfg.active = Some("mac".into());
        let active_changed = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &next.jobs,
            &next.statuses,
            &mut next_id,
        );
        assert_eq!(active_changed.plan.jobs, next.plan.jobs);

        cfg.remove_port_forward("mac", 3417);
        let removed = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &next.jobs,
            &next.statuses,
            &mut next_id,
        );
        assert_eq!(removed.jobs.len(), 1);
        assert_eq!(removed.jobs[0].rule, rule(3418, 3000));
        assert!(
            !removed
                .statuses
                .contains_key(&("mac".into(), rule(3417, 3417)))
        );
    }

    #[test]
    fn events_isolate_tunnel_errors_and_drop_old_ids() {
        let mac = binding("mac");
        let cfg = config_with(&mac, &[rule(3417, 3417)]);
        let mut next_id = 1;
        let initial = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        let mut statuses = initial.statuses.clone();
        assert!(!apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::TunnelFailed {
                job_id: 99,
                message: "stale".into(),
            }
        ));
        assert_eq!(statuses.values().next(), Some(&PortForwardStatus::Starting));
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
            },
        );
        assert!(apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::TunnelFailed {
                job_id: 1,
                message: "remote down".into(),
            }
        ));
        assert_eq!(
            statuses.values().next(),
            Some(&PortForwardStatus::Running {
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
                last_error: Some("remote down".into()),
            })
        );
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::BindFailed {
                job_id: 1,
                message: "address in use".into(),
            },
        );
        assert_eq!(
            statuses.values().next(),
            Some(&PortForwardStatus::Error("address in use".into()))
        );
        assert!(!apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::Stopped { job_id: 1 }
        ));
    }

    #[test]
    fn bind_failure_stays_isolated_between_rules() {
        let mac = binding("mac");
        let mut cfg = config_with(&mac, &[rule(3417, 3417)]);
        cfg.add_port_forward("mac", rule(3418, 3000)).unwrap();
        let mut next_id = 1;
        let initial = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        assert_eq!(initial.jobs.len(), 2);
        let mut statuses = initial.statuses.clone();
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
            },
        );
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::BindFailed {
                job_id: 2,
                message: "address in use".into(),
            },
        );
        assert_eq!(
            statuses.get(&("mac".into(), rule(3417, 3417))),
            Some(&PortForwardStatus::Running {
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
                last_error: None,
            })
        );
        assert_eq!(
            statuses.get(&("mac".into(), rule(3418, 3000))),
            Some(&PortForwardStatus::Error("address in use".into()))
        );
        // 失败的规则不影响另一条规则的错误/状态更新。
        apply_forward_event(
            &initial.jobs,
            &mut statuses,
            ForwardEvent::TunnelFailed {
                job_id: 1,
                message: "remote down".into(),
            },
        );
        assert_eq!(
            statuses.get(&("mac".into(), rule(3418, 3000))),
            Some(&PortForwardStatus::Error("address in use".into()))
        );
        assert!(matches!(
            statuses.get(&("mac".into(), rule(3417, 3417))),
            Some(PortForwardStatus::Running {
                last_error: Some(error),
                ..
            }) if error == "remote down"
        ));
    }

    #[test]
    fn no_rules_or_missing_remote_slots_produce_no_jobs() {
        let cfg = RemoteConfig::default();
        let mut next_id = 1;
        let none = reconcile(&cfg, &[], &[], &BTreeMap::new(), &mut next_id);
        assert!(none.plan.jobs.is_empty());
        assert!(none.statuses.is_empty());
        assert_eq!(next_id, 1);

        let mac = binding("mac");
        let cfg = config_with(&mac, &[rule(3417, 3417)]);
        let missing = reconcile(&cfg, &[], &[], &BTreeMap::new(), &mut next_id);
        assert!(missing.plan.jobs.is_empty());
        assert!(missing.statuses.is_empty());

        let mut no_rules = cfg.clone();
        no_rules.port_forwards.clear();
        let empty_rules = reconcile(
            &no_rules,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        assert!(empty_rules.plan.jobs.is_empty());
        assert!(empty_rules.statuses.is_empty());
    }

    #[test]
    fn capability_removal_marks_unsupported_and_drops_jobs() {
        let mac = binding("mac");
        let cfg = config_with(&mac, &[rule(3417, 3417)]);
        let mut next_id = 1;
        let initial = reconcile(
            &cfg,
            &[slot(&mac, true, true)],
            &[],
            &BTreeMap::new(),
            &mut next_id,
        );
        let next = reconcile(
            &cfg,
            &[slot(&mac, false, true)],
            &initial.jobs,
            &initial.statuses,
            &mut next_id,
        );
        assert!(next.plan.jobs.is_empty());
        assert_eq!(
            next.statuses.values().next(),
            Some(&PortForwardStatus::Unsupported)
        );
        let mut ignored = next.statuses.clone();
        assert!(!apply_forward_event(
            &next.jobs,
            &mut ignored,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr: SocketAddr::from(([127, 0, 0, 1], 3417)),
            }
        ));
        assert_eq!(ignored, next.statuses);
    }
}
