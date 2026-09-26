//! Token accounting: every provider request's reported usage, recorded after its turn commits.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::{RequestPurpose, TokenUsage};

use super::StoreError;
use crate::principal::Principal;

/// One provider request's usage.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageRecord {
    pub session_id: String,
    pub owner: Principal,
    /// The provider id ([`drawboy::ProviderKind::id`]).
    pub provider: String,
    pub model: String,
    pub purpose: RequestPurpose,
    pub usage: TokenUsage,
    /// The estimated cost in US dollars, when the model's prices are known.
    pub cost_usd: Option<f64>,
    pub recorded_at: DateTime<Utc>,
}

/// Where usage goes.
#[async_trait]
pub trait UsageRecorder: Send + Sync {
    async fn record(&self, records: &[UsageRecord]) -> Result<(), StoreError>;
}

/// Records nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoUsage;

#[async_trait]
impl UsageRecorder for NoUsage {
    async fn record(&self, _records: &[UsageRecord]) -> Result<(), StoreError> {
        Ok(())
    }
}
