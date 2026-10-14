//! The provider port over `drawboy_providers`, `drawboy_offered_models`, and the
//! `assistant_state` key of `drawboy_settings`.

use async_trait::async_trait;
use drawboy::{ModelFacts, ModelSettings};
use drawboy_host::store::{
    Adoption, AssistantState, KeyUpdate, OfferedModel, ProviderRecord, ProviderStore,
    ProviderUpdate, PutOutcome, StoreError,
};
use serde::{Deserialize, Serialize};
use sqlx::AssertSqlSafe;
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

fn state_text(state: &AssistantState) -> String {
    serde_json::to_string(&StoredState {
        enabled: state.enabled,
        active_provider: state.active_provider.clone(),
    })
    .expect("the state always serializes")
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
        sqlx::query(
            "INSERT INTO drawboy_settings (key, value) VALUES ($1, $2::json) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(STATE_KEY)
        .bind(state_text(state))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError> {
        sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drawboy_providers ORDER BY provider"
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?
        .iter()
        .map(record_from)
        .collect()
    }

    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError> {
        sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drawboy_providers WHERE provider = $1"
        )))
        .bind(provider)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row))
        .transpose()
    }

    async fn put(&self, provider: &str, update: &ProviderUpdate) -> Result<PutOutcome, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        let row = match &update.api_key {
            // The key stays only where it was entered: the row must still name that endpoint.
            KeyUpdate::Keep { base_url } => sqlx::query(AssertSqlSafe(format!(
                "UPDATE drawboy_providers SET model = $3, base_url = $4, settings = $5::json, \
                     updated_at = now() \
                 WHERE provider = $1 AND base_url = $2 RETURNING {COLUMNS}"
            )))
            .bind(provider)
            .bind(base_url)
            .bind(&update.model)
            .bind(&update.base_url)
            .bind(settings_text(&update.settings))
            .fetch_optional(&mut *transaction)
            .await
            .map_err(store_error)?,
            KeyUpdate::Clear | KeyUpdate::Set(_) => {
                let key = match &update.api_key {
                    KeyUpdate::Set(key) => key.as_str(),
                    _ => "",
                };
                sqlx::query(AssertSqlSafe(format!(
                    "INSERT INTO drawboy_providers (provider, api_key, model, base_url, settings) \
                     VALUES ($1, $2, $3, $4, $5::json) \
                     ON CONFLICT (provider) DO UPDATE SET \
                         api_key = EXCLUDED.api_key, model = EXCLUDED.model, \
                         base_url = EXCLUDED.base_url, settings = EXCLUDED.settings, \
                         updated_at = now() \
                     RETURNING {COLUMNS}"
                )))
                .bind(provider)
                .bind(key)
                .bind(&update.model)
                .bind(&update.base_url)
                .bind(settings_text(&update.settings))
                .fetch_optional(&mut *transaction)
                .await
                .map_err(store_error)?
            }
        };
        let Some(row) = row else {
            return Ok(PutOutcome::Moved);
        };
        if !update.offered.is_empty() {
            let models: Vec<&str> = update
                .offered
                .iter()
                .map(|measured| measured.model.as_str())
                .collect();
            let facts: Vec<String> = update
                .offered
                .iter()
                .map(|measured| {
                    serde_json::to_string(&measured.facts).expect("model facts always serialize")
                })
                .collect();
            sqlx::query(
                "UPDATE drawboy_offered_models AS offered \
                 SET facts = measured.facts::json, measured_at = $2 \
                 FROM UNNEST($3::text[], $4::text[]) AS measured(model, facts) \
                 WHERE offered.provider = $1 AND offered.model = measured.model",
            )
            .bind(provider)
            .bind(&update.base_url)
            .bind(models)
            .bind(facts)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        transaction.commit().await.map_err(store_error)?;
        record_from(&row).map(PutOutcome::Saved)
    }

    async fn adopt(
        &self,
        provider: &str,
        update: &ProviderUpdate,
        state: &AssistantState,
    ) -> Result<Adoption, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        // The state row decides: a concurrent adoption's insert waits for this one and finds it.
        let adopted: Option<(bool,)> = sqlx::query_as(
            "INSERT INTO drawboy_settings (key, value) VALUES ($1, $2::json) \
             ON CONFLICT (key) DO NOTHING RETURNING true",
        )
        .bind(STATE_KEY)
        .bind(state_text(state))
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        if adopted.is_none() {
            transaction.rollback().await.map_err(store_error)?;
            return match self.state().await? {
                Some(stored) => Ok(Adoption::Declined(stored)),
                None => Err(StoreError::Transient(
                    "the assistant state changed during an adoption".to_owned(),
                )),
            };
        }
        let key = match &update.api_key {
            KeyUpdate::Set(key) => key.as_str(),
            KeyUpdate::Keep { .. } | KeyUpdate::Clear => "",
        };
        sqlx::query(
            "INSERT INTO drawboy_providers (provider, api_key, model, base_url, settings) \
             VALUES ($1, $2, $3, $4, $5::json) ON CONFLICT (provider) DO NOTHING",
        )
        .bind(provider)
        .bind(key)
        .bind(&update.model)
        .bind(&update.base_url)
        .bind(settings_text(&update.settings))
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(Adoption::Adopted)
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
        let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT provider, model, label, facts::text, measured_at FROM drawboy_offered_models \
             ORDER BY position",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.into_iter()
            .map(|(provider, model, label, facts, measured_at)| {
                let facts: ModelFacts = serde_json::from_str(&facts)
                    .map_err(|error| corrupt("offered model", error))?;
                Ok(OfferedModel {
                    provider,
                    model,
                    label,
                    facts,
                    measured_at,
                })
            })
            .collect()
    }

    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError> {
        // One transaction: a refused entry (an unknown provider, a pair offered twice) rolls the
        // whole list back. Whole-list replacements serialize on the table lock (reads go on): two
        // saves racing on an emptied table would otherwise collide on its positions.
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("LOCK TABLE drawboy_offered_models IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        sqlx::query("DELETE FROM drawboy_offered_models")
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        for (position, offered) in models.iter().enumerate() {
            sqlx::query(
                "INSERT INTO drawboy_offered_models \
                     (provider, model, label, facts, measured_at, position) \
                 VALUES ($1, $2, $3, $4::json, $5, $6)",
            )
            .bind(&offered.provider)
            .bind(&offered.model)
            .bind(&offered.label)
            .bind(serde_json::to_string(&offered.facts).expect("model facts always serialize"))
            .bind(&offered.measured_at)
            .bind(i32::try_from(position).unwrap_or(i32::MAX))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        transaction.commit().await.map_err(store_error)?;
        Ok(())
    }
}
