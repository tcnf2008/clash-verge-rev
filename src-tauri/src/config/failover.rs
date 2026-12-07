use crate::{constants, utils::dirs};
use anyhow::{Context as _, Result, bail};
use clash_verge_logging::{Type, logging};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::LazyLock,
};
use tokio::sync::RwLock;

const DEFAULT_INTERVAL_SECS: u64 = 60;
const MIN_INTERVAL_SECS: u64 = 10;
const MAX_INTERVAL_SECS: u64 = 86_400;
const DEFAULT_TIMEOUT_MS: u32 = 4000;
const MIN_TIMEOUT_MS: u32 = 500;
const MAX_TIMEOUT_MS: u32 = 30000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GroupFailoverPolicy {
    pub enabled: bool,
    pub priority_nodes: Vec<String>,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_url: Option<String>,
}

const fn default_interval_secs() -> u64 {
    DEFAULT_INTERVAL_SECS
}

const fn default_timeout_ms() -> u32 {
    DEFAULT_TIMEOUT_MS
}

impl Default for GroupFailoverPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            priority_nodes: Vec::new(),
            interval_secs: DEFAULT_INTERVAL_SECS,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            test_url: None,
        }
    }
}

impl GroupFailoverPolicy {
    /// Normalizes bounds and deduplicates priority nodes while preserving order.
    pub fn normalize(mut self) -> Self {
        self.interval_secs = self.interval_secs.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS);
        self.timeout_ms = self.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        self.test_url = self
            .test_url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());

        let mut seen = HashSet::with_capacity(self.priority_nodes.len());
        self.priority_nodes
            .retain(|node| !node.is_empty() && seen.insert(node.clone()));
        self
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(url) = self.test_url.as_deref() {
            let parsed = tauri::Url::parse(url).with_context(|| format!("invalid testUrl: {url}"))?;
            if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
                bail!("testUrl must be an http/https URL with a host");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FailoverFile {
    #[serde(default)]
    profiles: BTreeMap<String, BTreeMap<String, GroupFailoverPolicy>>,
}

struct FailoverStore {
    loaded: bool,
    data: FailoverFile,
}

static STORE: LazyLock<RwLock<FailoverStore>> = LazyLock::new(|| {
    RwLock::new(FailoverStore {
        loaded: false,
        data: FailoverFile::default(),
    })
});

fn config_path() -> Result<PathBuf> {
    Ok(dirs::app_home_dir()?.join(constants::files::FAILOVER_CONFIG))
}

async fn ensure_loaded() -> Result<()> {
    {
        let guard = STORE.read().await;
        if guard.loaded {
            return Ok(());
        }
    }

    let path = config_path()?;
    let parsed = match tokio::fs::read_to_string(&path).await {
        Ok(content) => serde_yaml_ng::from_str::<FailoverFile>(&content).map_err(|err| {
            logging!(error, Type::Config, "failed to parse failover config at {path:?}: {err}");
            anyhow::anyhow!("failed to parse failover config at {path:?}: {err}")
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => FailoverFile::default(),
        Err(err) => return Err(err).with_context(|| format!("failed to read failover config at {path:?}")),
    };

    let mut guard = STORE.write().await;
    if !guard.loaded {
        guard.data = parsed;
        guard.loaded = true;
    }
    Ok(())
}

async fn persist_locked(data: &FailoverFile) -> Result<()> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let yaml = serde_yaml_ng::to_string(data)?;
    let tmp_path = path.with_extension("yaml.tmp");
    tokio::fs::write(&tmp_path, yaml)
        .await
        .with_context(|| format!("failed to write temp failover config at {tmp_path:?}"))?;
    tokio::fs::rename(&tmp_path, &path)
        .await
        .with_context(|| format!("failed to replace failover config at {path:?}"))
}

pub async fn get_policy(profile_uid: &str, group_name: &str) -> Result<Option<GroupFailoverPolicy>> {
    ensure_loaded().await?;
    let guard = STORE.read().await;
    Ok(guard
        .data
        .profiles
        .get(profile_uid)
        .and_then(|groups| groups.get(group_name))
        .cloned())
}

pub async fn get_profile_policies(profile_uid: &str) -> Result<BTreeMap<String, GroupFailoverPolicy>> {
    ensure_loaded().await?;
    let guard = STORE.read().await;
    Ok(guard
        .data
        .profiles
        .get(profile_uid)
        .cloned()
        .unwrap_or_default())
}

pub async fn set_policy(profile_uid: &str, group_name: &str, policy: GroupFailoverPolicy) -> Result<GroupFailoverPolicy> {
    if group_name.trim().is_empty() {
        bail!("group name cannot be empty");
    }
    ensure_loaded().await?;
    let normalized = policy.normalize();
    normalized.validate()?;
    let mut guard = STORE.write().await;
    let mut next_data = guard.data.clone();
    next_data
        .profiles
        .entry(profile_uid.to_string())
        .or_default()
        .insert(group_name.to_string(), normalized.clone());
    persist_locked(&next_data).await?;
    guard.data = next_data;
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_clamps_bounds_and_deduplicates_nodes() {
        let policy = GroupFailoverPolicy {
            enabled: true,
            priority_nodes: vec![
                "NodeA".into(),
                "NodeB".into(),
                "NodeA".into(),
                "".into(),
                "NodeC".into(),
            ],
            interval_secs: 2,
            timeout_ms: 100,
            test_url: Some("  http://cp.cloudflare.com/generate_204  ".into()),
        }
        .normalize();

        assert_eq!(policy.priority_nodes, vec!["NodeA", "NodeB", "NodeC"]);
        assert_eq!(policy.interval_secs, MIN_INTERVAL_SECS);
        assert_eq!(policy.timeout_ms, MIN_TIMEOUT_MS);
        assert_eq!(
            policy.test_url.as_deref(),
            Some("http://cp.cloudflare.com/generate_204")
        );
        assert!(policy.validate().is_ok());
    }

    #[test]
    fn validate_rejects_non_http_test_url() {
        let invalid = GroupFailoverPolicy {
            test_url: Some("ftp://example.com".into()),
            ..Default::default()
        }
        .normalize();
        assert!(invalid.validate().is_err());
    }
}
