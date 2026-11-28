//! Commercial/audit extension points.

use std::sync::Arc;

/// One auditable event emitted by the control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub kind: String,
    pub peer_id: String,
    pub detail: String,
    pub occurred_at: i64,
}

/// Optional audit sink. Implementations must be non-blocking or enqueue their
pub trait AuditHook: Send + Sync {
    fn record(&self, event: &AuditEvent);
}

/// Default community build sink.
pub struct NoopAuditHook;

impl AuditHook for NoopAuditHook {
    fn record(&self, _event: &AuditEvent) {}
}

/// Optional license policy. The community gate always permits the basic
pub trait LicenseGate: Send + Sync {
    fn is_enterprise(&self) -> bool;
    fn validate(&self, key: &str) -> bool;
}

pub struct CommunityLicenseGate;

impl LicenseGate for CommunityLicenseGate {
    fn is_enterprise(&self) -> bool {
        false
    }

    fn validate(&self, _key: &str) -> bool {
        false
    }
}

/// Container passed through the Web Server state.
#[derive(Clone)]
pub struct CommercialHooks {
    pub audit: Arc<dyn AuditHook>,
    pub license: Arc<dyn LicenseGate>,
}

impl Default for CommercialHooks {
    fn default() -> Self {
        Self {
            audit: Arc::new(NoopAuditHook),
            license: Arc::new(CommunityLicenseGate),
        }
    }
}

impl CommercialHooks {
    pub fn from_env() -> Self {
        // Reserved for a commercial build: a future binary can replace the
        let hooks = Self::default();
        if let Ok(key) = std::env::var("TAROMESH_LICENSE_KEY") {
            let key = key.trim();
            if !key.is_empty() && !hooks.license.validate(key) {
                tracing::info!(
                    "未识别 TAROMESH_LICENSE_KEY；继续以基础社区版模式运行（商业授权 Hook 已预留）"
                );
            }
        }
        hooks
    }

    pub fn audit(
        &self,
        kind: impl Into<String>,
        peer_id: impl Into<String>,
        detail: impl Into<String>,
    ) {
        self.audit.record(&AuditEvent {
            kind: kind.into(),
            peer_id: peer_id.into(),
            detail: detail.into(),
            occurred_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs() as i64)
                .unwrap_or(0),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn community_defaults_are_safe() {
        let hooks = CommercialHooks::default();
        assert!(!hooks.license.is_enterprise());
        assert!(!hooks.license.validate("anything"));
        hooks.audit("test", "p1", "noop");
    }
}
