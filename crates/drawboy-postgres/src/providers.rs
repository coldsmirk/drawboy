//! The provider port over `drawboy_providers`, `drawboy_offered_models`, and the
//! `assistant_state` key of `drawboy_settings`.

use async_trait::async_trait;
use drawboy::{ModelFacts, ModelSettings};
use drawboy_host::store::{
    AssistantState, KeyUpdate, OfferedModel, ProviderRecord, ProviderStore, ProviderUpdate,
    StoreError,
};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::error::{corrupt, store_error};

const STATE_KEY: &str = "assistant_state";

/// The stored form of [`AssistantState`].
#[derive(Serialize, Deserialize)]
struct StoredState {
    enabled: bool,
    active_provider: Option<String>,
}

pub struct PostgresProviderStore {
    pool: PgPool,
}

impl PostgresProviderStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

const COLUMNS: &str = "provider, api_key, model, base_url, settings::text AS settings, updated_at";

fn record_from(row: &PgRow) -> Result<ProviderRecord, StoreError> {
    let settings: String = row.try_get("settings").map_err(store_error)?;
    let settings: ModelSettings =
        serde_json::from_str(&settings).map_err(|error| corrupt("provider setting", error))?;
    let read = || -> Result<ProviderRecord, sqlx::Error> {
        Ok(ProviderRecord {
            provider: row.try_get("provider")?,
            api_key: row.try_get("api_key")?,
            model: row.try_get("model")?,
            base_url: row.try_get("base_url")?,
            settings,
            updated_at: row.try_get("updated_at")?,
        })
    };
    read().map_err(store_error)
}

fn settings_text(settings: &ModelSettings) -> String {
    serde_json::to_string(settings).expect("model settings always serialize")
}

#[async_trait]
impl ProviderStore for PostgresProviderStore {
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        let stored: Option<(String,)> =
            sqlx::query_as("SELECT value::text FROM drawboy_settings WHERE key = $1")
                .bind(STATE_KEY)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        stored
            .map(|(value,)| {
                serde_json::from_str::<StoredState>(&value)
                    .map(|state| AssistantState {
                        enabled: state.enabled,
                        active_provider: state.active_provider,
                    })
                    .map_err(|error| corrupt("assistant state", error))
            })
            .transpose()
    }

    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError> {
        let value = serde_json::to_string(&StoredState {
            enabled: state.enabled,
            active_provider: state.active_provider.clone(),
        })
        .expect("the state always serializes");
        sqlx::query(
            "INSERT INTO drawboy_settings (key, value) VALUES ($1, $2::json) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(STATE_KEY)
        .bind(value)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError> {
        sqlx::query(&format!(
            "SELECT {COLUMNS} FROM drawboy_providers ORDER BY provider"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?
        .iter()
        .map(record_from)
        .collect()
    }

    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError> {
        sqlx::query(&format!(
            "SELECT {COLUMNS} FROM drawboy_providers WHERE provider = $1"
        ))
        .bind(provider)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row))
        .transpose()
    }

    async fn put(
        &self,
        provider: &str,
        update: &ProviderUpdate,
    ) -> Result<ProviderRecord, StoreError> {
        let (keep, key) = match &update.api_key {
            KeyUpdate::Keep => (true, ""),
            KeyUpdate::Clear => (false, ""),
            KeyUpdate::Set(key) => (false, key.as_str()),
        };
        let row = sqlx::query(&format!(
            "INSERT INTO drawboy_providers (provider, api_key, model, base_url, settings) \
             VALUES ($1, $2, $3, $4, $5::json) \
             ON CONFLICT (provider) DO UPDATE SET \
                 api_key = CASE WHEN $6 THEN drawboy_providers.api_key ELSE EXCLUDED.api_key END, \
                 model = EXCLUDED.model, base_url = EXCLUDED.base_url, \
                 settings = EXCLUDED.settings, updated_at = now() \
             RETURNING {COLUMNS}"
        ))
        .bind(provider)
        .bind(key)
        .bind(&update.model)
        .bind(&update.base_url)
        .bind(settings_text(&update.settings))
        .bind(keep)
        .fetch_one(&self.pool)
        .await
        .map_err(store_error)?;
        record_from(&row)
    }

    async fn delete(&self, provider: &str) -> Result<bool, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        let deleted = sqlx::query("DELETE FROM drawboy_providers WHERE provider = $1")
            .bind(provider)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?
            .rows_affected()
            > 0;
        // The active pointer clears with its provider.
        sqlx::query(
            "UPDATE drawboy_settings \
             SET value = json_build_object('enabled', (value->>'enabled')::boolean, 'active_provider', NULL), \
                 updated_at = now() \
             WHERE key = $1 AND value->>'active_provider' = $2",
        )
        .bind(STATE_KEY)
        .bind(provider)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        // The provider's offered models went with it (ON DELETE CASCADE).
        Ok(deleted)
    }

    async fn offered(&self) -> Result<Vec<OfferedModel>, StoreError> {
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT provider, model, label, facts::text FROM drawboy_offered_models \
             ORDER BY position",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.into_iter()
            .map(|(provider, model, label, facts)| {
                let facts: ModelFacts = serde_json::from_str(&facts)
                    .map_err(|error| corrupt("offered model", error))?;
                Ok(OfferedModel {
                    provider,
                    model,
                    label,
                    facts,
                })
            })
            .collect()
    }

    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError> {
        // One transaction: a refused entry (an unknown provider, a pair offered twice) rolls the
        // whole list back.
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("DELETE FROM drawboy_offered_models")
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        for (position, offered) in models.iter().enumerate() {
            sqlx::query(
                "INSERT INTO drawboy_offered_models (provider, model, label, facts, position) \
                 VALUES ($1, $2, $3, $4::json, $5)",
            )
            .bind(&offered.provider)
            .bind(&offered.model)
            .bind(&offered.label)
            .bind(serde_json::to_string(&offered.facts).expect("model facts always serialize"))
            .bind(i32::try_from(position).unwrap_or(i32::MAX))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        transaction.commit().await.map_err(store_error)?;
        Ok(())
    }
}
