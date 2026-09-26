//! Token accounting into `drawboy_usage`.

use async_trait::async_trait;
use drawboy_host::store::{StoreError, UsageRecord, UsageRecorder};
use sqlx::PgPool;

use crate::error::store_error;

/// Records usage rows.
pub struct PostgresUsage {
    pool: PgPool,
}

impl PostgresUsage {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn tokens(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[async_trait]
impl UsageRecorder for PostgresUsage {
    async fn record(&self, records: &[UsageRecord]) -> Result<(), StoreError> {
        if records.is_empty() {
            return Ok(());
        }
        let texts = |field: fn(&UsageRecord) -> &str| records.iter().map(field).collect::<Vec<_>>();
        let counts = |field: fn(&UsageRecord) -> u64| {
            records
                .iter()
                .map(|record| tokens(field(record)))
                .collect::<Vec<_>>()
        };
        sqlx::query(
            "INSERT INTO drawboy_usage (session_id, owner, provider, model, purpose, input_tokens, \
                 cache_read_tokens, cache_write_tokens, output_tokens, reasoning_tokens, cost_usd, \
                 recorded_at) \
             SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], \
                 $6::bigint[], $7::bigint[], $8::bigint[], $9::bigint[], $10::bigint[], \
                 $11::double precision[], $12::timestamptz[])",
        )
        .bind(texts(|record| &record.session_id))
        .bind(texts(|record| record.owner.id()))
        .bind(texts(|record| &record.provider))
        .bind(texts(|record| &record.model))
        .bind(texts(|record| record.purpose.as_str()))
        .bind(counts(|record| record.usage.input))
        .bind(counts(|record| record.usage.cache_read))
        .bind(counts(|record| record.usage.cache_write))
        .bind(counts(|record| record.usage.output))
        .bind(counts(|record| record.usage.reasoning))
        .bind(
            records
                .iter()
                .map(|record| record.cost_usd)
                .collect::<Vec<_>>(),
        )
        .bind(
            records
                .iter()
                .map(|record| record.recorded_at)
                .collect::<Vec<_>>(),
        )
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }
}
