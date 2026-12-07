use super::CmdResult;
use crate::{
    cmd::StringifyErr as _,
    config::{
        Config,
        failover::{self, GroupFailoverPolicy},
    },
    core::{
        handle::Handle,
        node_failover::{GroupFailoverRuntimeStatus, NodeFailover},
    },
};
use clash_verge_proxy_view::ProxyViewV1;
use std::collections::BTreeMap;

/// Merges one selection pair into fresh backend state to avoid stale-list overwrites.
#[tauri::command]
#[specta::specta]
pub async fn record_selected_node(group_name: String, node: String) -> CmdResult<()> {
    crate::config::profiles::record_selected_node(&group_name, &node)
        .await
        .stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn switch_proxy_node(group_name: String, proxy_name: String, unfix: bool) -> CmdResult<()> {
    crate::feat::switch_proxy_node(&group_name, &proxy_name, unfix)
        .await
        .stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn get_proxy_view() -> CmdResult<ProxyViewV1> {
    let runtime = Config::runtime().await.latest_arc();
    let mihomo = Handle::mihomo();
    crate::feat::proxy_view::load_proxy_view(
        runtime.config.as_ref(),
        mihomo.get_proxies(),
        mihomo.get_proxy_providers(),
    )
    .await
    .stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn get_group_failover_policy(group_name: String) -> CmdResult<Option<GroupFailoverPolicy>> {
    let profiles = Config::profiles().await;
    let Some(uid) = profiles.latest_arc().current.as_deref().map(str::to_owned) else {
        return Ok(None);
    };
    failover::get_policy(&uid, &group_name).await.stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn get_profile_failover_policies() -> CmdResult<BTreeMap<String, GroupFailoverPolicy>> {
    let profiles = Config::profiles().await;
    let Some(uid) = profiles.latest_arc().current.as_deref().map(str::to_owned) else {
        return Ok(BTreeMap::new());
    };
    failover::get_profile_policies(&uid).await.stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn set_group_failover_policy(
    group_name: String,
    policy: GroupFailoverPolicy,
) -> CmdResult<GroupFailoverPolicy> {
    NodeFailover::global()
        .upsert_policy(&group_name, policy)
        .await
        .stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn get_failover_statuses() -> CmdResult<Vec<GroupFailoverRuntimeStatus>> {
    Ok(NodeFailover::global().get_statuses())
}

#[tauri::command]
#[specta::specta]
pub async fn trigger_group_failover_check(group_name: String) -> CmdResult<Option<GroupFailoverRuntimeStatus>> {
    Ok(NodeFailover::global().check_group_now(&group_name, false).await)
}
