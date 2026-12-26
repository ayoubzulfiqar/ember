use crate::session::state::{CompactionRecord, KeepaliveRecord, SessionSnapshot, TurnRecord};
use crate::session::store::SqliteStore;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub enum StoreWrite {
    UpsertProject {
        hash: String,
        path: PathBuf,
        name: Option<String>,
        ts_ms: i64,
    },
    UpsertSession(SessionSnapshot),
    InsertTurn(TurnRecord),
    InsertCompaction(CompactionRecord),
    InsertKeepalive(KeepaliveRecord),
}

#[derive(Clone)]
pub struct WriteBehind {
    tx: mpsc::Sender<StoreWrite>,
    store: SqliteStore,
    durable: bool,
}

impl WriteBehind {
    pub fn spawn(store: SqliteStore, durable: bool) -> (Self, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel::<StoreWrite>(1024);
        let handle = tokio::spawn(flush_loop(store.clone(), rx));
        (Self { tx, store, durable }, handle)
    }

    /// Non-blocking enqueue. Drops on full queue (logs WARN) unless `durable = true`.
    pub fn push(&self, item: StoreWrite) {
        if self.durable {
            let store = self.store.clone();
            drop(tokio::task::spawn_blocking(move || {
                if let Err(e) = store.apply_writes_batch(&[item]) {
                    tracing::warn!(error = %e, "durable write failed");
                }
            }));
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(item) {
            tracing::warn!("write-behind queue full; dropping telemetry record");
        }
    }

    /// Flush synchronously (used in tests and graceful shutdown).
    pub async fn flush_sync(&self, items: Vec<StoreWrite>) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.apply_writes_batch(&items)).await?
    }

    pub fn is_durable(&self) -> bool {
        self.durable
    }

    /// Drop sender clone? Callers drop `WriteBehind` and await the JoinHandle to drain cleanly.
    pub fn sender(&self) -> &mpsc::Sender<StoreWrite> {
        &self.tx
    }
}

async fn flush_loop(store: SqliteStore, mut rx: mpsc::Receiver<StoreWrite>) {
    let mut buffer = Vec::with_capacity(128);
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            n = rx.recv_many(&mut buffer, 128) => {
                if n == 0 {
                    break;
                }
                if buffer.len() >= 128 {
                    let batch = std::mem::take(&mut buffer);
                    let s = store.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = s.apply_writes_batch(&batch) {
                            tracing::warn!(error = %e, count = batch.len(), "write-behind batch flush failed");
                        }
                    }).await;
                }
            }
            _ = tick.tick() => {
                if !buffer.is_empty() {
                    let batch = std::mem::take(&mut buffer);
                    let s = store.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = s.apply_writes_batch(&batch) {
                            tracing::warn!(error = %e, count = batch.len(), "write-behind tick flush failed");
                        }
                    }).await;
                }
            }
        }
    }

    // Drain anything remaining on shutdown.
    if !buffer.is_empty() {
        let s = store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = s.apply_writes_batch(&buffer) {
                tracing::warn!(error = %e, "write-behind shutdown flush failed");
            }
        })
        .await;
    }
}
