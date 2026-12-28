use crate::session::key::SessionKey;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct CachedSession {
    pub key: SessionKey,
    pub created_at: Instant,
    pub created_at_ms: i64,
    pub last_turn_at: AtomicU64, // unix nanos
    pub last_model: RwLock<Option<Arc<str>>>,
    pub last_provider: RwLock<Option<Arc<str>>>,
    pub context_tokens: AtomicU64,
    pub turn_count: AtomicU32,
    pub total_cost_usd: AtomicU64, // f64 bits
    pub cold_miss_usd: AtomicU64,  // f64 bits
    pub warm_model: RwLock<Option<Arc<str>>>,
    pub warm_until: AtomicU64, // unix nanos, 0 = none
    pub dirty: AtomicBool,
    pub last_turn_cost_usd: AtomicU64,
    pub last_turn_cold_miss_usd: AtomicU64,
    pub last_accounting: RwLock<AccountingStatus>,
    pub last_compacted: AtomicBool,
    pub(crate) request_generation: AtomicU64,
}

impl CachedSession {
    pub fn new(key: SessionKey, now_nanos: u64) -> Self {
        Self {
            key,
            created_at: Instant::now(),
            created_at_ms: (now_nanos / 1_000_000) as i64,
            last_turn_at: AtomicU64::new(now_nanos),
            last_model: RwLock::new(None),
            last_provider: RwLock::new(None),
            context_tokens: AtomicU64::new(0),
            turn_count: AtomicU32::new(0),
            total_cost_usd: AtomicU64::new(0f64.to_bits()),
            cold_miss_usd: AtomicU64::new(0f64.to_bits()),
            warm_model: RwLock::new(None),
            warm_until: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            last_turn_cost_usd: AtomicU64::new(0f64.to_bits()),
            last_turn_cold_miss_usd: AtomicU64::new(0f64.to_bits()),
            last_accounting: RwLock::new(AccountingStatus::Legacy),
            last_compacted: AtomicBool::new(false),
            request_generation: AtomicU64::new(0),
        }
    }

    pub fn from_snapshot(snap: SessionSnapshot) -> Self {
        let key = SessionKey::new(&snap.project_hash, &snap.agent, &snap.conversation_id);
        let last_nanos = (snap.last_turn_at.max(0) as u64).saturating_mul(1_000_000);
        Self {
            key,
            created_at: Instant::now(),
            created_at_ms: snap.created_at,
            last_turn_at: AtomicU64::new(last_nanos),
            last_model: RwLock::new(snap.last_model.map(Arc::from)),
            last_provider: RwLock::new(snap.last_provider.map(Arc::from)),
            context_tokens: AtomicU64::new(snap.context_tokens.max(0) as u64),
            turn_count: AtomicU32::new(snap.turn_count.max(0) as u32),
            total_cost_usd: AtomicU64::new(snap.total_cost_usd.to_bits()),
            cold_miss_usd: AtomicU64::new(snap.cold_miss_usd.to_bits()),
            warm_model: RwLock::new(snap.warm_model.map(Arc::from)),
            warm_until: AtomicU64::new(
                snap.warm_until_unix
                    .map(|s| (s.max(0) as u64).saturating_mul(1_000_000_000))
                    .unwrap_or(0),
            ),
            dirty: AtomicBool::new(false),
            last_turn_cost_usd: AtomicU64::new(0f64.to_bits()),
            last_turn_cold_miss_usd: AtomicU64::new(0f64.to_bits()),
            last_accounting: RwLock::new(AccountingStatus::Legacy),
            last_compacted: AtomicBool::new(false),
            request_generation: AtomicU64::new(0),
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let warm_until_nanos = self.warm_until.load(Ordering::Relaxed);
        SessionSnapshot {
            id: self.key.to_storage_id(),
            project_hash: self.key.project_hash.to_string(),
            agent: self.key.agent.to_string(),
            conversation_id: self.key.conversation_id.to_string(),
            created_at: self.created_at_ms,
            last_turn_at: (self.last_turn_at.load(Ordering::Relaxed) / 1_000_000) as i64,
            last_model: self.last_model.read().as_ref().map(|m| m.to_string()),
            last_provider: self.last_provider.read().as_ref().map(|p| p.to_string()),
            context_tokens: self.context_tokens.load(Ordering::Relaxed) as i64,
            turn_count: self.turn_count.load(Ordering::Relaxed) as i64,
            total_cost_usd: f64::from_bits(self.total_cost_usd.load(Ordering::Relaxed)),
            cold_miss_usd: f64::from_bits(self.cold_miss_usd.load(Ordering::Relaxed)),
            warm_model: self.warm_model.read().as_ref().map(|m| m.to_string()),
            warm_until_unix: if warm_until_nanos == 0 {
                None
            } else {
                Some((warm_until_nanos / 1_000_000_000) as i64)
            },
            status: "active".to_string(),
        }
    }

    pub fn last_turn_at_nanos(&self) -> u64 {
        self.last_turn_at.load(Ordering::Relaxed)
    }

    pub fn pause_at(&self, now_nanos: u64) -> Duration {
        Duration::from_nanos(now_nanos.saturating_sub(self.last_turn_at_nanos()))
    }

    /// Approximate a previously persisted turn as a monotonic instant.
    /// Returns the current instant if the platform cannot represent the earlier instant.
    /// Use [Self::pause_at] to measure gaps across restarts.
    pub fn last_turn_instant(&self) -> Instant {
        let now = Instant::now();
        now.checked_sub(self.pause_at(crate::util::now_unix_nanos()))
            .unwrap_or(now)
    }

    pub fn set_last_turn_at_nanos(&self, nanos: u64) {
        let previous = self.last_turn_at.swap(nanos, Ordering::Relaxed);
        let warm_until = self.warm_until.load(Ordering::Relaxed);
        if warm_until > 0 {
            self.warm_until.store(
                nanos.saturating_add(warm_until.saturating_sub(previous)),
                Ordering::Relaxed,
            );
        }
    }

    pub fn last_model(&self) -> Option<Arc<str>> {
        self.last_model.read().clone()
    }

    pub fn set_last_model(&self, model: Arc<str>) {
        *self.last_model.write() = Some(model);
    }

    pub fn set_last_provider(&self, provider: Arc<str>) {
        *self.last_provider.write() = Some(provider);
    }

    pub fn last_provider(&self) -> Option<Arc<str>> {
        self.last_provider.read().clone()
    }

    pub fn turn_count(&self) -> u32 {
        self.turn_count.load(Ordering::Relaxed)
    }

    pub fn set_turn_count(&self, count: u32) {
        self.turn_count.store(count, Ordering::Relaxed);
    }

    pub fn context_tokens(&self) -> u64 {
        self.context_tokens.load(Ordering::Relaxed)
    }

    pub fn add_cost(&self, delta_total: f64, delta_cold_miss: f64) {
        add_f64_atomic(&self.total_cost_usd, delta_total);
        add_f64_atomic(&self.cold_miss_usd, delta_cold_miss);
    }

    pub fn total_cost_usd(&self) -> f64 {
        f64::from_bits(self.total_cost_usd.load(Ordering::Relaxed))
    }

    pub fn cold_miss_usd(&self) -> f64 {
        f64::from_bits(self.cold_miss_usd.load(Ordering::Relaxed))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_turn(
        &self,
        now_nanos: u64,
        model_used: &str,
        provider: &str,
        context_tokens: u64,
        cost_usd: f64,
        cold_miss_usd: f64,
        ttl_nanos: u64,
        compacted: bool,
    ) {
        self.last_turn_at.store(now_nanos, Ordering::Relaxed);
        *self.last_model.write() = Some(Arc::from(model_used));
        *self.last_provider.write() = Some(Arc::from(provider));
        *self.warm_model.write() = Some(Arc::from(model_used));
        self.warm_until
            .store(now_nanos.saturating_add(ttl_nanos), Ordering::Relaxed);
        self.context_tokens.store(context_tokens, Ordering::Relaxed);
        self.turn_count.fetch_add(1, Ordering::Relaxed);
        self.add_cost(cost_usd, cold_miss_usd);
        self.last_turn_cost_usd
            .store(cost_usd.to_bits(), Ordering::Relaxed);
        self.last_turn_cold_miss_usd
            .store(cold_miss_usd.to_bits(), Ordering::Relaxed);
        self.last_compacted.store(compacted, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
    }
}

fn add_f64_atomic(atom: &AtomicU64, delta: f64) {
    let mut current = atom.load(Ordering::Relaxed);
    loop {
        let next = (f64::from_bits(current) + delta).to_bits();
        match atom.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub id: String,
    pub project_hash: String,
    pub agent: String,
    pub conversation_id: String,
    pub created_at: i64,
    pub last_turn_at: i64,
    pub last_model: Option<String>,
    pub last_provider: Option<String>,
    pub context_tokens: i64,
    pub turn_count: i64,
    pub total_cost_usd: f64,
    pub cold_miss_usd: f64,
    pub warm_model: Option<String>,
    pub warm_until_unix: Option<i64>,
    pub status: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountingStatus {
    #[default]
    Legacy,
    Measured,
    MissingUsage,
    MissingPricing,
}

impl AccountingStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Measured => "measured",
            Self::MissingUsage => "missing_usage",
            Self::MissingPricing => "missing_pricing",
        }
    }

    pub(super) fn from_str(value: &str) -> Self {
        match value {
            "measured" => Self::Measured,
            "missing_usage" => Self::MissingUsage,
            "missing_pricing" => Self::MissingPricing,
            _ => Self::Legacy,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRecord {
    pub session_id: String,
    pub project_hash: String,
    pub agent: String,
    pub ts: i64,
    pub model_requested: String,
    pub model_used: String,
    pub provider: String,
    pub pause_seconds: Option<f64>,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_create_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub cold_miss_usd: f64,
    pub route_decision: String,
    pub cache_prediction: String,
    pub compacted: bool,
    #[serde(default)]
    pub derived_from_body: bool,
    #[serde(default)]
    pub accounting_status: AccountingStatus,
    #[serde(default)]
    pub response_cache_hit: bool,
    #[serde(default)]
    pub latency_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionRecord {
    pub session_id: String,
    pub ts: i64,
    pub tokens_before: i64,
    pub tokens_after: i64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeepaliveRecord {
    pub session_id: String,
    pub ts: i64,
    pub model: String,
    pub cost_usd: f64,
    pub hit: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub hash: String,
    pub path: String,
    pub name: Option<String>,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub session_count: i64,
    pub total_usd: f64,
}
