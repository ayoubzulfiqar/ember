use crate::session::state::{CompactionRecord, KeepaliveRecord, SessionSnapshot, TurnRecord};
use crate::session::store::SqliteStore;
use crate::warmth::WarmthEntry;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};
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
    UpsertPrefixWarmth(WarmthEntry),
}

enum Command {
    Write {
        items: Vec<StoreWrite>,
        done: Option<oneshot::Sender<anyhow::Result<()>>>,
    },
    Delete {
        session_id: String,
        done: oneshot::Sender<anyhow::Result<bool>>,
    },
    Barrier(oneshot::Sender<()>),
    Stop,
}

#[derive(Clone)]
pub struct WriteBehind {
    tx: mpsc::Sender<Command>,
    durable: bool,
}

impl WriteBehind {
    pub fn spawn(store: SqliteStore, durable: bool) -> (Self, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(256);
        let handle = tokio::spawn(run_writer(store, rx));
        (Self { tx, durable }, handle)
    }

    pub async fn push(&self, item: StoreWrite) -> anyhow::Result<()> {
        self.push_batch(vec![item]).await
    }

    /// Queue a whole transaction. Durable requests await its commit.
    pub async fn push_batch(&self, items: Vec<StoreWrite>) -> anyhow::Result<()> {
        if self.durable {
            self.flush_sync(items).await
        } else {
            self.send(Command::Write { items, done: None }).await
        }
    }

    pub async fn flush_sync(&self, items: Vec<StoreWrite>) -> anyhow::Result<()> {
        let (done, result) = oneshot::channel();
        self.send(Command::Write {
            items,
            done: Some(done),
        })
        .await?;
        result.await?
    }

    pub async fn barrier(&self) -> anyhow::Result<()> {
        let (done, result) = oneshot::channel();
        self.send(Command::Barrier(done)).await?;
        Ok(result.await?)
    }

    pub async fn delete_session(&self, session_id: String) -> anyhow::Result<bool> {
        let (done, result) = oneshot::channel();
        self.send(Command::Delete { session_id, done }).await?;
        result.await?
    }

    pub async fn shutdown(&self) -> anyhow::Result<()> {
        self.send(Command::Stop).await
    }

    pub fn is_durable(&self) -> bool {
        self.durable
    }

    async fn send(&self, command: Command) -> anyhow::Result<()> {
        self.tx
            .send(command)
            .await
            .map_err(|_| anyhow::anyhow!("telemetry writer has stopped"))
    }
}

async fn run_writer(store: SqliteStore, mut rx: mpsc::Receiver<Command>) {
    while let Some(command) = rx.recv().await {
        match command {
            Command::Write { items, done } => {
                let store = store.clone();
                let result = tokio::task::spawn_blocking(move || store.apply_writes_batch(&items))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                if let Err(error) = &result {
                    tracing::warn!(%error, "telemetry transaction failed");
                }
                if let Some(done) = done {
                    let _ = done.send(result);
                }
            }
            Command::Delete { session_id, done } => {
                let store = store.clone();
                let result = tokio::task::spawn_blocking(move || store.delete_session(&session_id))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                let _ = done.send(result);
            }
            Command::Barrier(done) => {
                let _ = done.send(());
            }
            Command::Stop => rx.close(),
        }
    }
}
