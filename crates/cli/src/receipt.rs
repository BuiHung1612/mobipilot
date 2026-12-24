//! Stable public CLI names; receipt semantics are shared with MCP and the daemon.
pub use wire::{Dispatch, Observation, Receipt, Verification};
impl wire::ReplyView for crate::client::Reply {
    fn ok(&self) -> bool {
        self.success
    }
    fn body(&self) -> &serde_json::Value {
        &self.data
    }
    fn error_code(&self) -> Option<&str> {
        self.code.as_deref()
    }
}
impl From<crate::client::Reply> for wire::StepReply {
    fn from(r: crate::client::Reply) -> Self {
        Self {
            success: r.success,
            data: r.data,
            error: r.error,
            code: r.code,
            warning: r.warning,
        }
    }
}
impl From<wire::StepReply> for crate::client::Reply {
    fn from(r: wire::StepReply) -> Self {
        Self {
            success: r.success,
            data: r.data,
            error: r.error,
            code: r.code,
            warning: r.warning,
        }
    }
}
