use crate::session::key::SessionKey;
use crate::session::state::{CachedSession, SessionSnapshot};
use crate::session::store::SqliteStore;
use crate::session::write_behind::WriteBehind;
use crate::util::now_unix_nanos;
use dashmap::DashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

const SESSION_LOCKS: usize = 64;

#[derive(Clone)]
pub struct SessionCache {
    entries: Arc<DashMap<SessionKey, Arc<CachedSession>>>,
    locks: Arc<[Mutex<()>; SESSION_LOCKS]>,
    max_entries: usize,
    session_ttl: Duration,
}

impl SessionCache {
    pub fn new(max_entries: usize, session_ttl: Duration) -> Self {
        Self {
            entries: Arc::new(DashMap::new()),
            locks: Arc::new(std::array::from_fn(|_| Mutex::new(()))),
            max_entries,
            session_ttl,
        }
    }

    /// Lock-free lookup (< 200ns).
    pub fn get(&self, key: &SessionKey) -> Option<Arc<CachedSession>> {
        self.entries.get(key).map(|e| Arc::clone(e.value()))
    }

    pub fn get_by_storage_id(&self, storage_id: &str) -> Option<Arc<CachedSession>> {
        for entry in self.entries.iter() {
            if entry.key().to_storage_id() == storage_id {
                return Some(Arc::clone(entry.value()));
            }
        }
        None
    }

    pub fn insert(&self, session: Arc<CachedSession>) {
        if self.entries.len() >= self.max_entries {
            if let Some(evict_key) = self
                .entries
                .iter()
                .filter(|entry| Arc::strong_count(entry.value()) == 1)
                .min_by_key(|e| e.value().last_turn_at_nanos())
                .map(|e| e.key().clone())
            {
                self.entries
                    .remove_if(&evict_key, |_, session| Arc::strong_count(session) == 1);
            }
        }
        self.entries.insert(session.key.clone(), session);
    }

    pub fn remove(&self, key: &SessionKey) -> Option<Arc<CachedSession>> {
        self.entries.remove(key).map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) async fn lock_session(&self, storage_id: &str) -> MutexGuard<'_, ()> {
        let mut hasher = DefaultHasher::new();
        storage_id.hash(&mut hasher);
        self.locks[hasher.finish() as usize % SESSION_LOCKS]
            .lock()
            .await
    }

    /// Return the canonical cached session, loading from SQLite once on a miss.
    pub async fn get_or_load(
        &self,
        key: &SessionKey,
        store: &SqliteStore,
        writer: &WriteBehind,
    ) -> anyhow::Result<(Arc<CachedSession>, bool)> {
        if let Some(existing) = self.get(key) {
            return Ok((existing, true));
        }

        let storage_id = key.to_storage_id();
        let _guard = self.lock_session(&storage_id).await;
        if let Some(existing) = self.get(key) {
            return Ok((existing, true));
        }
        writer.barrier().await?;
        let store = store.clone();
        let loaded_id = storage_id.clone();
        let loaded = tokio::task::spawn_blocking(move || store.load_session(&loaded_id)).await??;

        let existed = loaded.is_some();
        let session = Arc::new(match loaded {
            Some(snapshot) => CachedSession::from_snapshot(snapshot),
            None => CachedSession::new(key.clone(), now_unix_nanos()),
        });
        self.insert(Arc::clone(&session));
        Ok((session, existed))
    }

    /// Preload active sessions from the last `window` into memory at startup.
    pub fn preload_recent(&self, store: &SqliteStore, window: Duration) -> anyhow::Result<usize> {
        let cutoff_ms = (crate::util::now_unix_ms()).saturating_sub(window.as_millis() as i64);
        let sessions = store.load_recent_sessions(cutoff_ms, self.max_entries)?;
        let count = sessions.len();
        for snap in sessions {
            let session = Arc::new(CachedSession::from_snapshot(snap));
            self.entries.insert(session.key.clone(), session);
        }
        Ok(count)
    }

    /// Remove sessions idle longer than `session_ttl`, returning dirty snapshots to flush.
    pub fn sweep(&self, now_nanos: u64) -> Vec<SessionSnapshot> {
        let ttl_nanos = self.session_ttl.as_nanos() as u64;
        let mut expired = Vec::new();
        let mut dirty_snapshots = Vec::new();

        for entry in self.entries.iter() {
            let last = entry.value().last_turn_at_nanos();
            if now_nanos.saturating_sub(last) > ttl_nanos {
                expired.push(entry.key().clone());
            }
        }

        for key in expired {
            if let Some((_, session)) = self.entries.remove_if(&key, |_, session| {
                Arc::strong_count(session) == 1
                    && now_nanos.saturating_sub(session.last_turn_at_nanos()) > ttl_nanos
            }) {
                if session.dirty.swap(false, Ordering::Relaxed) {
                    dirty_snapshots.push(session.snapshot());
                }
            }
        }
        dirty_snapshots
    }

    /// Return snapshots of sessions active within the last `window` (for `ember status --verbose`).
    pub fn active_since(&self, now_nanos: u64, window: Duration) -> Vec<SessionSnapshot> {
        let cutoff = now_nanos.saturating_sub(window.as_nanos() as u64);
        let mut out = Vec::new();
        for entry in self.entries.iter() {
            if entry.value().last_turn_at_nanos() >= cutoff {
                out.push(entry.value().snapshot());
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.last_turn_at));
        out
    }

    /// Snapshot all dirty sessions without evicting them.
    pub fn take_dirty_snapshots(&self) -> Vec<SessionSnapshot> {
        let mut out = Vec::new();
        for entry in self.entries.iter() {
            if entry.value().dirty.swap(false, Ordering::Relaxed) {
                out.push(entry.value().snapshot());
            }
        }
        out
    }
}
