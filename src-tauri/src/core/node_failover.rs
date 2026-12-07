use crate::{
    config::{
        Config,
        failover::{self, GroupFailoverPolicy},
    },
    core::{
        handle::Handle,
        notify::{Refresh, announce},
        tray::Tray,
    },
    process::AsyncHandler,
    singleton,
};
use clash_verge_logging::{Type, logging};
use parking_lot::Mutex;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{Instant, sleep, sleep_until},
};

const DEFAULT_TEST_URL: &str = "http://cp.cloudflare.com/generate_204";
const RETRY_DELAY_MS: u64 = 1500;
const IDLE_WAIT_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GroupFailoverRuntimeStatus {
    pub group_name: String,
    pub enabled: bool,
    pub active_node: Option<String>,
    pub last_delay_ms: Option<u32>,
    pub healthy: Option<bool>,
    pub last_checked_at: Option<i64>,
    pub last_switched_at: Option<i64>,
    pub last_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct SchedulerState {
    policies: BTreeMap<String, GroupFailoverPolicy>,
    profile_uid: Option<String>,
    next_due: HashMap<String, Instant>,
    statuses: BTreeMap<String, GroupFailoverRuntimeStatus>,
    group_locks: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    generation: u64,
}

fn get_group_lock(state: &mut SchedulerState, group_name: &str) -> Arc<tokio::sync::Mutex<()>> {
    state
        .group_locks
        .entry(group_name.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

pub struct NodeFailover {
    state: Arc<Mutex<SchedulerState>>,
    notify: Arc<Notify>,
    config_lock: tokio::sync::Mutex<()>,
}

singleton!(NodeFailover, NODE_FAILOVER_INSTANCE);

impl NodeFailover {
    fn new() -> Self {
        let state = Arc::new(Mutex::new(SchedulerState::default()));
        let notify = Arc::new(Notify::new());
        let runner_state = Arc::clone(&state);
        let runner_notify = Arc::clone(&notify);
        AsyncHandler::spawn(move || async move {
            run_loop(runner_state, runner_notify).await;
        });
        Self {
            state,
            notify,
            config_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub async fn init(&self) {
        self.reload().await;
    }

    pub async fn reload(&self) {
        let _config_guard = self.config_lock.lock().await;
        let profile_uid = Config::profiles().await.latest_arc().current.as_deref().map(str::to_owned);
        let policies = match profile_uid.as_deref() {
            Some(uid) => failover::get_profile_policies(uid).await.unwrap_or_default(),
            None => BTreeMap::new(),
        };

        {
            let mut guard = self.state.lock();
            let state = &mut *guard;
            let now = Instant::now();
            state.generation = state.generation.wrapping_add(1);
            state.profile_uid = profile_uid;
            state.policies = policies;
            state.next_due.clear();
            state.statuses.retain(|name, _| state.policies.contains_key(name));
            state.group_locks.retain(|name, _| state.policies.contains_key(name));
            for (group_name, policy) in &state.policies {
                if policy.enabled && !policy.priority_nodes.is_empty() {
                    state.next_due.insert(group_name.clone(), now);
                }
            }
        }
        self.notify.notify_one();
    }

    pub async fn upsert_policy(&self, group_name: &str, policy: GroupFailoverPolicy) -> anyhow::Result<GroupFailoverPolicy> {
        let saved = {
            let _config_guard = self.config_lock.lock().await;
            let profile_uid = Config::profiles()
                .await
                .latest_arc()
                .current
                .as_deref()
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("no active profile"))?;

            let saved = failover::set_policy(&profile_uid, group_name, policy).await?;
            let should_enforce_top = saved.enabled && !saved.priority_nodes.is_empty();

            {
                let mut guard = self.state.lock();
                if guard.profile_uid.as_deref() == Some(profile_uid.as_str()) {
                    guard.generation = guard.generation.wrapping_add(1);
                    guard.policies.insert(group_name.to_string(), saved.clone());
                    if should_enforce_top {
                        guard
                            .next_due
                            .insert(group_name.to_string(), Instant::now() + Duration::from_secs(saved.interval_secs));
                    } else {
                        guard.next_due.remove(group_name);
                    }
                    guard
                        .statuses
                        .entry(group_name.to_string())
                        .and_modify(|s| s.enabled = saved.enabled)
                        .or_insert_with(|| GroupFailoverRuntimeStatus {
                            group_name: group_name.to_string(),
                            enabled: saved.enabled,
                            active_node: None,
                            last_delay_ms: None,
                            healthy: None,
                            last_checked_at: None,
                            last_switched_at: None,
                            last_message: None,
                        });
                }
            }
            saved
        };
        self.notify.notify_one();

        // Immediately ensure the highest-priority available node is active when enabling/saving.
        if saved.enabled && !saved.priority_nodes.is_empty() {
            let _ = self.check_group_now(group_name, true).await;
        }

        Ok(saved)
    }

    pub async fn check_group_now(&self, group_name: &str, prefer_highest: bool) -> Option<GroupFailoverRuntimeStatus> {
        let group_lock = {
            let mut guard = self.state.lock();
            get_group_lock(&mut guard, group_name)
        };
        let _group_guard = group_lock.lock().await;

        let (policy, generation) = {
            let guard = self.state.lock();
            (guard.policies.get(group_name).cloned(), guard.generation)
        };
        let policy = policy?;

        if !policy.enabled || policy.priority_nodes.is_empty() {
            return self.get_status(group_name);
        }

        let default_url = resolve_default_test_url().await;
        let status = evaluate_group(group_name, &policy, &default_url, prefer_highest).await;
        if apply_status_if_current(&self.state, group_name, generation, policy.interval_secs, &status) {
            self.notify.notify_one();
            Some(status)
        } else {
            self.get_status(group_name)
        }
    }

    pub fn get_statuses(&self) -> Vec<GroupFailoverRuntimeStatus> {
        let guard = self.state.lock();
        guard.statuses.values().cloned().collect()
    }

    pub fn get_status(&self, group_name: &str) -> Option<GroupFailoverRuntimeStatus> {
        let guard = self.state.lock();
        guard.statuses.get(group_name).cloned()
    }
}

fn apply_status_if_current(
    state: &Arc<Mutex<SchedulerState>>,
    group_name: &str,
    expected_generation: u64,
    interval_secs: u64,
    status: &GroupFailoverRuntimeStatus,
) -> bool {
    let mut guard = state.lock();
    if guard.generation != expected_generation {
        return false;
    }
    let Some(policy) = guard.policies.get(group_name) else {
        return false;
    };
    if !policy.enabled || policy.priority_nodes.is_empty() {
        return false;
    }

    let mut merged = status.clone();
    if merged.last_switched_at.is_none() {
        merged.last_switched_at = guard.statuses.get(group_name).and_then(|s| s.last_switched_at);
    }
    guard.statuses.insert(group_name.to_string(), merged);
    guard
        .next_due
        .insert(group_name.to_string(), Instant::now() + Duration::from_secs(interval_secs));
    true
}

async fn run_loop(state: Arc<Mutex<SchedulerState>>, notify: Arc<Notify>) {
    loop {
        let next_task = {
            let guard = state.lock();
            guard
                .next_due
                .iter()
                .min_by_key(|(_, due)| *due)
                .map(|(name, due)| (name.clone(), *due))
        };

        let Some((group_name, due)) = next_task else {
            tokio::select! {
                _ = notify.notified() => {}
                _ = sleep(Duration::from_secs(IDLE_WAIT_SECS)) => {}
            }
            continue;
        };

        let now = Instant::now();
        if due > now {
            tokio::select! {
                _ = notify.notified() => continue,
                _ = sleep_until(due) => {}
            }
        }

        let group_lock = {
            let mut guard = state.lock();
            get_group_lock(&mut guard, &group_name)
        };
        let _group_guard = group_lock.lock().await;

        let (maybe_policy, generation, still_due) = {
            let guard = state.lock();
            let still_due = guard.next_due.get(&group_name).is_some_and(|d| *d <= Instant::now());
            (guard.policies.get(&group_name).cloned(), guard.generation, still_due)
        };

        if !still_due {
            continue;
        }

        let Some(policy) = maybe_policy.filter(|p| p.enabled && !p.priority_nodes.is_empty()) else {
            state.lock().next_due.remove(&group_name);
            continue;
        };

        let default_url = resolve_default_test_url().await;
        let status = evaluate_group(&group_name, &policy, &default_url, false).await;
        apply_status_if_current(&state, &group_name, generation, policy.interval_secs, &status);
    }
}

async fn resolve_default_test_url() -> String {
    Config::verge()
        .await
        .latest_arc()
        .default_latency_test
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_TEST_URL)
        .to_string()
}

async fn evaluate_group(
    group_name: &str,
    policy: &GroupFailoverPolicy,
    default_url: &str,
    prefer_highest: bool,
) -> GroupFailoverRuntimeStatus {
    let now_ts = chrono::Utc::now().timestamp();
    let test_url = policy.test_url.as_deref().unwrap_or(default_url);
    let mihomo = Handle::mihomo();

    let group_info = match mihomo.get_proxy_by_name(group_name).await {
        Ok(info) => info,
        Err(err) => {
            logging!(debug, Type::Core, "[NodeFailover] failed to query group {group_name}: {err:#}");
            return GroupFailoverRuntimeStatus {
                group_name: group_name.to_string(),
                enabled: true,
                active_node: None,
                last_delay_ms: None,
                healthy: None,
                last_checked_at: Some(now_ts),
                last_switched_at: None,
                last_message: Some(format!("Group unavailable: {err}")),
            };
        }
    };

    let valid_members: Option<HashSet<String>> = group_info
        .all
        .as_ref()
        .map(|all| all.iter().cloned().collect());
    let current_node = group_info.now.as_deref().filter(|s| !s.is_empty());

    let in_priority_list = current_node.is_some_and(|cur| policy.priority_nodes.iter().any(|n| n == cur));

    // Normal sticky path: probe only the active node if it belongs to the priority list.
    if !prefer_highest && in_priority_list && let Some(cur) = current_node {
        if let Some(delay) = probe_with_debounce(cur, test_url, policy.timeout_ms).await {
            return GroupFailoverRuntimeStatus {
                group_name: group_name.to_string(),
                enabled: true,
                active_node: Some(cur.to_string()),
                last_delay_ms: Some(delay),
                healthy: Some(true),
                last_checked_at: Some(now_ts),
                last_switched_at: None,
                last_message: None,
            };
        }

        logging!(
            warn,
            Type::Core,
            "[NodeFailover] active node [{cur}] in [{group_name}] is unhealthy; failing over by priority"
        );
    }

    let candidates = select_failover_candidates(
        &policy.priority_nodes,
        valid_members.as_ref(),
        if prefer_highest || !in_priority_list {
            None
        } else {
            current_node
        },
    );

    for candidate in candidates {
        if let Some(delay) = probe_once(&candidate, test_url, policy.timeout_ms).await {
            let switched = current_node != Some(candidate.as_str());
            if switched {
                if let Err(err) = switch_group_node(group_name, &candidate).await {
                    logging!(
                        warn,
                        Type::Core,
                        "[NodeFailover] failed to switch [{group_name}] -> [{candidate}]: {err:#}"
                    );
                    continue;
                }
                logging!(
                    info,
                    Type::Core,
                    "[NodeFailover] switched [{group_name}] -> [{candidate}] ({delay}ms)"
                );
            }

            return GroupFailoverRuntimeStatus {
                group_name: group_name.to_string(),
                enabled: true,
                active_node: Some(candidate.clone()),
                last_delay_ms: Some(delay),
                healthy: Some(true),
                last_checked_at: Some(now_ts),
                last_switched_at: switched.then_some(now_ts),
                last_message: switched.then(|| format!("Switched to {candidate} ({delay}ms)")),
            };
        }
    }

    GroupFailoverRuntimeStatus {
        group_name: group_name.to_string(),
        enabled: true,
        active_node: current_node.map(str::to_owned),
        last_delay_ms: None,
        healthy: Some(false),
        last_checked_at: Some(now_ts),
        last_switched_at: None,
        last_message: Some("All prioritized nodes unavailable".to_string()),
    }
}

async fn switch_group_node(group_name: &str, candidate: &str) -> anyhow::Result<()> {
    Handle::mihomo().select_node_for_group(group_name, candidate).await?;
    if let Err(err) = crate::config::profiles::record_selected_node(group_name, candidate).await {
        logging!(
            warn,
            Type::Core,
            "[NodeFailover] switched [{group_name}] -> [{candidate}] but failed to record selection: {err:#}"
        );
    }
    announce(Refresh::Proxies);
    let _ = Tray::global().update_menu().await;
    Ok(())
}

async fn probe_with_debounce(node: &str, test_url: &str, timeout_ms: u32) -> Option<u32> {
    if let Some(delay) = probe_once(node, test_url, timeout_ms).await {
        return Some(delay);
    }
    sleep(Duration::from_millis(RETRY_DELAY_MS)).await;
    probe_once(node, test_url, timeout_ms).await
}

async fn probe_once(node: &str, test_url: &str, timeout_ms: u32) -> Option<u32> {
    let mihomo = Handle::mihomo();
    match mihomo.delay_proxy_by_name(node, test_url, timeout_ms).await {
        Ok(res) if is_delay_available(res.delay, timeout_ms) => Some(res.delay),
        Ok(_) => None,
        Err(err) => {
            logging!(debug, Type::Core, "[NodeFailover] probe failed for [{node}]: {err:#}");
            None
        }
    }
}

pub const fn is_delay_available(delay_ms: u32, timeout_ms: u32) -> bool {
    delay_ms > 0 && delay_ms < timeout_ms
}

pub fn select_failover_candidates(
    priority_nodes: &[String],
    valid_members: Option<&HashSet<String>>,
    exclude_node: Option<&str>,
) -> Vec<String> {
    priority_nodes
        .iter()
        .filter(|node| exclude_node != Some(node.as_str()))
        .filter(|node| valid_members.is_none_or(|members| members.contains(node.as_str())))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_availability_respects_zero_and_timeout() {
        assert!(!is_delay_available(0, 4000));
        assert!(is_delay_available(1, 4000));
        assert!(is_delay_available(3999, 4000));
        assert!(!is_delay_available(4000, 4000));
        assert!(!is_delay_available(5000, 4000));
    }

    #[test]
    fn candidate_selection_preserves_priority_and_filters_unavailable() {
        let priority = vec![
            "P1".to_string(),
            "P2".to_string(),
            "Missing".to_string(),
            "P3".to_string(),
        ];
        let valid: HashSet<String> = ["P1", "P2", "P3"].into_iter().map(str::to_string).collect();

        let candidates = select_failover_candidates(&priority, Some(&valid), Some("P2"));
        assert_eq!(candidates, vec!["P1", "P3"]);

        let initial_candidates = select_failover_candidates(&priority, Some(&valid), None);
        assert_eq!(initial_candidates, vec!["P1", "P2", "P3"]);
    }
}
