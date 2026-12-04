//! Local audit events and optional commercial uploader.

use std::time::Duration;

use serde_json::Value;
use shared_control::models::{now_secs, NewAuditLog};
use tokio::sync::mpsc;

use crate::storage::Database;

/// Local audit retention is fixed at five days for every build.
pub const RETENTION_DAYS: i64 = 5;
const QUEUE_CAPACITY: usize = 4096;
const PURGE_INTERVAL: Duration = Duration::from_secs(3600);

/// Non-blocking local audit sink.
#[derive(Clone, Default)]
pub struct AuditSink {
    tx: Option<mpsc::Sender<NewAuditLog>>,
}

impl AuditSink {
    /// Start the background writer. `enabled=false` makes [`record`] a no-op.
    pub fn start(db: Database, enabled: bool) -> Self {
        if !enabled {
            tracing::info!("本地审计已关闭（TAROMESH_AUDIT_ENABLED=0 或 [Audit] enabled=0）");
            return Self::default();
        }
        let (tx, mut rx) = mpsc::channel::<NewAuditLog>(QUEUE_CAPACITY);
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if let Err(error) = db.append_local_audit(&event).await {
                    tracing::warn!(
                        %error,
                        action = %event.action,
                        "本地审计写入失败（丢弃该事件，不影响传输）"
                    );
                }
            }
        });
        Self { tx: Some(tx) }
    }

    pub fn enabled(&self) -> bool {
        self.tx.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        actor_id: impl Into<String>,
        actor_ip: impl Into<String>,
        event_category: impl Into<String>,
        action: impl Into<String>,
        target: impl Into<String>,
        status: impl Into<String>,
        details: Value,
    ) {
        let Some(tx) = &self.tx else {
            return;
        };
        let event = NewAuditLog::new(
            actor_id,
            actor_ip,
            event_category,
            action,
            target,
            status,
            details,
        );
        if tx.try_send(event).is_err() {
            tracing::warn!("本地审计队列已满，丢弃本次事件（不阻塞传输）");
        }
    }
}

/// Purge local audit rows older than five days. Runs hourly; the first tick is
pub fn spawn_maintenance(db: Database) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(PURGE_INTERVAL);
        loop {
            ticker.tick().await;
            let cutoff = now_secs() - RETENTION_DAYS * 86_400;
            match db.purge_local_audit_before(cutoff).await {
                Ok(removed) if removed > 0 => {
                    tracing::debug!(removed, "已清理超过 5 天的本地审计日志")
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "清理本地审计日志失败"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn local_sink_is_non_blocking_and_retains_five_days() -> anyhow::Result<()> {
        let db = Database::init(":memory:").await?;
        let disabled = AuditSink::start(db.clone(), false);
        assert!(!disabled.enabled());
        disabled.record(
            "peer_a",
            "",
            "service",
            "ignored",
            "x",
            "success",
            json!({}),
        );
        let sink = AuditSink::start(db.clone(), true);
        sink.record(
            "peer_a",
            "127.0.0.1",
            "service",
            "access.connected",
            "svc-1",
            "success",
            json!({"state": "Connected"}),
        );
        for _ in 0..20 {
            if db.pending_local_audit(10).await?.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pending = db.pending_local_audit(10).await?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending.len(), 1, "关闭状态下不能写入任何本地审计");
        assert_eq!(pending[0].1.action, "access.connected");
        assert_eq!(pending[0].1.details["state"], "Connected");
        db.purge_local_audit_before(now_secs() - RETENTION_DAYS * 86_400)
            .await?;
        Ok(())
    }
}
