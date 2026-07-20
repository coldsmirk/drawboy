//! The provider port over `drawboy_providers` + the `drawboy_settings` KV (keys `enabled`,
//! `active_provider`).

use async_trait::async_trait;
use drawboy_axum::{AssistantState, ProviderRecord, ProviderStore, ProviderUpdate, StoreError};
use serde_json::{Value, json};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::error::store_error;

const ENABLED_KEY: &str = "enabled";
const ACTIVE_PROVIDER_KEY: &str = "active_provider";

pub struct PostgresProviderStore {
    pool: PgPool,
}

impl PostgresProviderStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn setting(&self, key: &str) -> Result<Option<Value>, StoreError> {
        Ok(
            sqlx::query("SELECT value FROM drawboy_settings WHERE key = $1")
                .bind(key)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?
                .map(|row| row.get::<Value, _>("value")),
        )
    }

    async fn put_setting(&self, key: &str, value: Value) -> Result<(), StoreError> {
        sqlx::query(
            r#"
            INSERT INTO drawboy_settings (key, value) VALUES ($1, $2)
            ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()
            "#,
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }
}

fn record_from(row: &PgRow) -> Result<ProviderRecord, sqlx::Error> {
    Ok(ProviderRecord {
        provider: row.try_get("provider")?,
        api_key: row.try_get("api_key")?,
        model: row.try_get("model")?,
        base_url: row.try_get("base_url")?,
        context_window: row.try_get("context_window")?,
        vision: row.try_get("vision")?,
    })
}

#[async_trait]
impl ProviderStore for PostgresProviderStore {
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        let enabled = self.setting(ENABLED_KEY).await?;
        let active = self.setting(ACTIVE_PROVIDER_KEY).await?;
        if enabled.is_none() && active.is_none() {
            // Nothing was ever saved: the env bootstrap applies (fresh installs only).
            return Ok(None);
        }
        Ok(Some(AssistantState {
            // Saving a provider activates the feature; only an explicit toggle turns it off.
            enabled: enabled.as_ref().and_then(Value::as_bool).unwrap_or(true),
            active_provider: active.as_ref().and_then(Value::as_str).map(str::to_owned),
        }))
    }

    async fn set_enabled(&self, enabled: bool) -> Result<(), StoreError> {
        self.put_setting(ENABLED_KEY, json!(enabled)).await
    }

    async fn set_active(&self, provider: Option<&str>) -> Result<(), StoreError> {
        self.put_setting(ACTIVE_PROVIDER_KEY, json!(provider)).await
    }

    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError> {
        let rows = sqlx::query("SELECT * FROM drawboy_providers ORDER BY provider")
            .fetch_all(&self.pool)
            .await
            .map_err(store_error)?;
        rows.iter()
            .map(|row| record_from(row).map_err(store_error))
            .collect()
    }

    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError> {
        sqlx::query("SELECT * FROM drawboy_providers WHERE provider = $1")
            .bind(provider)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?
            .map(|row| record_from(&row).map_err(store_error))
            .transpose()
    }

    async fn put(
        &self,
        provider: &str,
        update: ProviderUpdate,
    ) -> Result<ProviderRecord, StoreError> {
        // The tri-state key: NULL keeps the stored value (COALESCE), '' clears, else sets.
        let row = sqlx::query(
            r#"
            INSERT INTO drawboy_providers (provider, api_key, model, base_url, context_window, vision)
            VALUES ($1, COALESCE($2, ''), $3, $4, $5, $6)
            ON CONFLICT (provider) DO UPDATE SET
                api_key = COALESCE($2, drawboy_providers.api_key),
                model = EXCLUDED.model,
                base_url = EXCLUDED.base_url,
                context_window = EXCLUDED.context_window,
                vision = EXCLUDED.vision,
                updated_at = now()
            RETURNING *
            "#,
        )
        .bind(provider)
        .bind(update.api_key)
        .bind(update.model)
        .bind(update.base_url)
        .bind(update.context_window)
        .bind(update.vision)
        .fetch_one(&self.pool)
        .await
        .map_err(store_error)?;
        let saved = record_from(&row).map_err(store_error)?;

        // The first save adopts the store as authoritative and activates the saved provider —
        // from then on the settings keys exist and the env bootstrap never applies again.
        if self.state().await?.is_none() {
            self.set_enabled(true).await?;
            self.set_active(Some(provider)).await?;
        }
        Ok(saved)
    }

    async fn delete(&self, provider: &str) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM drawboy_providers WHERE provider = $1")
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        let removed = result.rows_affected() > 0;
        if removed
            && let Some(state) = self.state().await?
            && state.active_provider.as_deref() == Some(provider)
        {
            self.set_active(None).await?;
        }
        Ok(removed)
    }
}
