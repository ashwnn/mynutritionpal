//! Authentication: personal access tokens and OAuth 2.1.

pub mod oauth;
pub mod scopes;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqlitePool;

use crate::{
    Ledger,
    error::{Error, Result},
    service::audit,
};
use scopes::{Actor, Scope, ScopeSet};

/// Prefix for personal access tokens.
pub const PERSONAL_PREFIX: &str = "nlp_";
/// Prefix for OAuth access tokens.
pub const ACCESS_PREFIX: &str = "nla_";
/// Prefix for OAuth refresh tokens.
pub const REFRESH_PREFIX: &str = "nlr_";

/// Cryptographically secure random bytes.
pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| Error::Internal(format!("random: {e}")))?;
    Ok(buf)
}

/// New random secret with a prefix.
pub(crate) fn new_secret(prefix: &str) -> Result<String> {
    Ok(format!(
        "{prefix}{}",
        URL_SAFE_NO_PAD.encode(random_bytes::<32>()?)
    ))
}

pub(crate) fn hash_secret(secret: &str) -> String {
    crate::service::sha256_hex(secret.as_bytes())
}

/// Stores the owner password (Argon2id) used on the OAuth consent page.
pub async fn set_owner_password(pool: &SqlitePool, password: &str) -> Result<()> {
    if password.chars().count() < 12 {
        return Err(Error::validation(
            "owner password must be at least 12 characters",
        ));
    }
    if let Some(existing) = crate::db::get_setting(pool, "owner_password_hash").await?
        && verify_hash(&existing, password)
    {
        return Ok(());
    }
    let salt = SaltString::encode_b64(&random_bytes::<16>()?)
        .map_err(|e| Error::Internal(format!("salt: {e}")))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| Error::Internal(format!("hash password: {e}")))?
        .to_string();
    crate::db::set_setting(pool, "owner_password_hash", &hash).await
}

fn verify_hash(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

/// Checks the owner password.
pub(crate) async fn verify_owner_password(pool: &SqlitePool, password: &str) -> Result<bool> {
    Ok(crate::db::get_setting(pool, "owner_password_hash")
        .await?
        .is_some_and(|h| verify_hash(&h, password)))
}

/// Create a personal access token.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NewToken {
    /// Name, e.g. "Claude Desktop" or "backup script".
    pub name: String,
    /// Space-separated scopes (`read`, `write`, `delete`, `data:export`, `admin`, ...).
    pub scopes: String,
    /// Days until expiry (default: never).
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

/// A token as shown in listings (never includes the secret).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, sqlx::FromRow)]
pub struct TokenInfo {
    /// Token id.
    pub id: String,
    /// `personal`, `oauth_access` or `oauth_refresh`.
    pub kind: String,
    /// Name.
    pub name: String,
    /// First characters, to recognise the token.
    pub prefix: String,
    /// Scopes.
    pub scopes: String,
    /// OAuth client, if any.
    pub client_id: Option<String>,
    /// Created.
    pub created_at: String,
    /// Expires.
    pub expires_at: Option<String>,
    /// Last used.
    pub last_used_at: Option<String>,
    /// Revoked.
    pub revoked_at: Option<String>,
}

/// A newly created token. The secret is shown only once.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreatedToken {
    /// The secret bearer token. Store it now; it cannot be shown again.
    pub token: String,
    /// Token details.
    pub info: TokenInfo,
}

pub(crate) struct TokenRow<'a> {
    pub(crate) kind: &'a str,
    pub(crate) name: &'a str,
    pub(crate) secret: &'a str,
    pub(crate) scopes: &'a ScopeSet,
    pub(crate) client_id: Option<&'a str>,
    pub(crate) grant_id: Option<&'a str>,
    pub(crate) resource: Option<&'a str>,
    pub(crate) expires_at: Option<String>,
}

pub(crate) async fn insert_token(
    conn: &mut sqlx::SqliteConnection,
    t: TokenRow<'_>,
) -> Result<String> {
    let id = format!("tok_{}", crate::new_id());
    sqlx::query(
        "INSERT INTO api_tokens (id, kind, name, token_hash, prefix, scopes, client_id, grant_id, resource, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(t.kind)
    .bind(t.name)
    .bind(hash_secret(t.secret))
    .bind(&t.secret[..t.secret.len().min(10)])
    .bind(t.scopes.to_string())
    .bind(t.client_id)
    .bind(t.grant_id)
    .bind(t.resource)
    .bind(crate::now())
    .bind(t.expires_at)
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

impl Ledger {
    /// Creates a personal access token. Requires `admin` (or the local CLI).
    pub async fn create_token(&self, actor: &Actor, req: NewToken) -> Result<CreatedToken> {
        actor.require(Scope::Admin)?;
        let name = crate::service::require_text("name", &req.name, 100)?;
        let scopes = ScopeSet::parse(&req.scopes)?;
        if scopes.is_empty() {
            return Err(Error::validation("at least one scope is required"));
        }
        let secret = new_secret(PERSONAL_PREFIX)?;
        let expires_at = req.expires_in_days.map(|d| {
            (Utc::now() + Duration::days(i64::from(d)))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        });
        let mut tx = self.pool().begin().await?;
        let id = insert_token(
            &mut tx,
            TokenRow {
                kind: "personal",
                name: &name,
                secret: &secret,
                scopes: &scopes,
                client_id: None,
                grant_id: None,
                resource: None,
                expires_at,
            },
        )
        .await?;
        audit(
            &mut tx,
            actor,
            "create",
            "token",
            Some(&id),
            json!({ "name": name, "scopes": scopes.to_string() }),
        )
        .await?;
        tx.commit().await?;
        let info = sqlx::query_as("SELECT id, kind, name, prefix, scopes, client_id, created_at, expires_at, last_used_at, revoked_at FROM api_tokens WHERE id = ?")
            .bind(&id)
            .fetch_one(self.pool())
            .await?;
        Ok(CreatedToken {
            token: secret,
            info,
        })
    }

    /// Lists tokens (personal and OAuth access tokens).
    pub async fn list_tokens(
        &self,
        actor: &Actor,
        include_revoked: bool,
    ) -> Result<Vec<TokenInfo>> {
        actor.require(Scope::Admin)?;
        Ok(sqlx::query_as(
            "SELECT id, kind, name, prefix, scopes, client_id, created_at, expires_at, last_used_at, revoked_at FROM api_tokens
             WHERE kind != 'oauth_refresh' AND (? OR revoked_at IS NULL) ORDER BY created_at DESC",
        )
        .bind(include_revoked)
        .fetch_all(self.pool())
        .await?)
    }

    /// Revokes a token. OAuth tokens revoke their whole grant (access and refresh).
    pub async fn revoke_token(&self, actor: &Actor, id: &str) -> Result<serde_json::Value> {
        actor.require(Scope::Admin)?;
        let mut tx = self.pool().begin().await?;
        let grant: Option<Option<String>> =
            sqlx::query_scalar("SELECT grant_id FROM api_tokens WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(grant) = grant else {
            return Err(Error::not_found(format!("token `{id}`")));
        };
        let now = crate::now();
        let revoked = match grant {
            Some(g) => sqlx::query(
                "UPDATE api_tokens SET revoked_at = ? WHERE grant_id = ? AND revoked_at IS NULL",
            )
            .bind(&now)
            .bind(g),
            None => sqlx::query(
                "UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
            )
            .bind(&now)
            .bind(id),
        }
        .execute(&mut *tx)
        .await?
        .rows_affected();
        audit(
            &mut tx,
            actor,
            "revoke",
            "token",
            Some(id),
            json!({ "revoked": revoked }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "revoked": revoked }))
    }

    /// Lists OAuth clients and whether they currently hold access.
    pub async fn list_clients(&self, actor: &Actor) -> Result<serde_json::Value> {
        actor.require(Scope::Admin)?;
        let rows: Vec<(String, String, String, String, Option<String>, i64)> = sqlx::query_as(
            "SELECT c.client_id, c.client_name, c.redirect_uris, c.created_at, c.revoked_at,
                    (SELECT COUNT(*) FROM api_tokens t WHERE t.client_id = c.client_id AND t.revoked_at IS NULL
                       AND (t.expires_at IS NULL OR t.expires_at > ?)) AS active
             FROM oauth_clients c ORDER BY c.created_at DESC",
        )
        .bind(crate::now())
        .fetch_all(self.pool())
        .await?;
        Ok(json!(rows
            .into_iter()
            .map(|(id, name, uris, created, revoked, active)| json!({
                "client_id": id, "client_name": name,
                "redirect_uris": serde_json::from_str::<serde_json::Value>(&uris).unwrap_or_default(),
                "created_at": created, "revoked_at": revoked, "active_tokens": active,
            }))
            .collect::<Vec<_>>()))
    }

    /// Revokes an OAuth client and all of its tokens.
    pub async fn revoke_client(&self, actor: &Actor, client_id: &str) -> Result<serde_json::Value> {
        actor.require(Scope::Admin)?;
        let now = crate::now();
        let mut tx = self.pool().begin().await?;
        let changed = sqlx::query(
            "UPDATE oauth_clients SET revoked_at = COALESCE(revoked_at, ?) WHERE client_id = ?",
        )
        .bind(&now)
        .bind(client_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(Error::not_found(format!("client `{client_id}`")));
        }
        let tokens = sqlx::query(
            "UPDATE api_tokens SET revoked_at = ? WHERE client_id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(client_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        audit(
            &mut tx,
            actor,
            "revoke",
            "oauth_client",
            Some(client_id),
            json!({ "tokens_revoked": tokens }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "revoked": true, "tokens_revoked": tokens }))
    }

    /// Resolves a bearer token to an actor. `resource` is the audience required for OAuth tokens.
    pub async fn authenticate(&self, bearer: &str) -> Result<Actor> {
        let bearer = bearer.trim();
        if !(bearer.starts_with(PERSONAL_PREFIX) || bearer.starts_with(ACCESS_PREFIX)) {
            return Err(Error::Unauthorized);
        }
        let row: Option<(String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT t.id, t.name, t.scopes, t.expires_at, t.revoked_at, t.last_used_at, c.revoked_at
             FROM api_tokens t LEFT JOIN oauth_clients c ON c.client_id = t.client_id
             WHERE t.token_hash = ? AND t.kind IN ('personal', 'oauth_access')",
        )
        .bind(hash_secret(bearer))
        .fetch_optional(self.pool())
        .await?;
        let Some((id, name, scopes, expires_at, revoked_at, last_used, client_revoked)) = row
        else {
            return Err(Error::Unauthorized);
        };
        let now = crate::now();
        if revoked_at.is_some() || client_revoked.is_some() || expires_at.is_some_and(|e| e <= now)
        {
            return Err(Error::Unauthorized);
        }
        let stale = last_used
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .is_none_or(|t| Utc::now().signed_duration_since(t) > Duration::minutes(5));
        if stale {
            sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?")
                .bind(&now)
                .bind(&id)
                .execute(self.pool())
                .await?;
        }
        Ok(Actor {
            id,
            label: name,
            scopes: ScopeSet::parse(&scopes)?,
        })
    }
}
