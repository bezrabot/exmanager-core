//! Private, shared credential state. Every operation that spends a credential
//! runs in the same SQLite write transaction as the operation it authorizes.
use super::{ClientRecord, hash, secret};
use chrono::{DateTime, Utc};
use oxide_auth::primitives::{
    authorizer::Authorizer,
    grant::{Extensions, Grant, Value},
    issuer::{IssuedToken, Issuer, RefreshedToken, TokenType},
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

type Result<T> = rusqlite::Result<T>;
pub(super) const WEB_KIND: &str = "person-web";
const FIRM_INVITE: &str = "firm-invite";
const ACCESS_SECONDS: i64 = 10 * 60;
const REFRESH_SECONDS: i64 = 30 * 24 * 60 * 60;
const CODE_SECONDS: i64 = 90;
/// A spent refresh token is answered again for this long: a lost answer or
/// two windows of one client are not an attack.
const REFRESH_GRACE_SECONDS: i64 = 60;
const IDLE_CLIENT_SECONDS: i64 = 24 * 60 * 60;
pub(super) const REGISTRATION_WINDOW_SECONDS: i64 = 60;
const REGISTRATION_LIMIT: i64 = 20;

fn admits_registration(recent_pending: i64) -> bool {
    recent_pending < REGISTRATION_LIMIT
}

/// Whether a repeat of a refresh token spent at `spent_at` is still forgiven.
fn within_grace(spent_at: i64, now: i64) -> bool {
    spent_at > 0 && now - spent_at <= REFRESH_GRACE_SECONDS
}

#[derive(Clone)]
pub(super) struct Store(PathBuf);

impl Store {
    pub fn open(dir: &Path, issuer: &str) -> std::io::Result<Self> {
        let dir = dir.canonicalize()?;
        if !dir.is_dir()
            || fs::metadata(&dir)?.permissions().mode() & 0o077 != 0
            || dir.ancestors().any(|path| path.join(".git").exists())
            || dir.starts_with(env!("CARGO_MANIFEST_DIR"))
        {
            return Err(std::io::Error::other(
                "authorization needs a private directory (mode 0700) outside Git",
            ));
        }
        let path = dir.join("oauth.sqlite3");
        if let Ok(meta) = fs::symlink_metadata(&path)
            && (!meta.is_file() || meta.permissions().mode() & 0o077 != 0)
        {
            return Err(std::io::Error::other(
                "authorization needs a private database file",
            ));
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        let store = Self(path);
        store.initialize(issuer).map_err(|_| {
            std::io::Error::other(
                "cannot open authorization database (it must belong to this issuer)",
            )
        })?;
        Ok(store)
    }

    fn initialize(&self, issuer: &str) -> Result<()> {
        self.write(0, |tx| {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS settings (issuer TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS clients (id TEXT PRIMARY KEY, metadata TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS credentials (
                    id BLOB PRIMARY KEY NOT NULL, kind TEXT NOT NULL, owner TEXT NOT NULL,
                    client TEXT NOT NULL, expires INTEGER NOT NULL, family BLOB, grant_data TEXT
                 );
                 CREATE INDEX IF NOT EXISTS by_owner ON credentials(owner);
                 CREATE INDEX IF NOT EXISTS by_expiry ON credentials(expires);
                 CREATE INDEX IF NOT EXISTS by_family ON credentials(family);",
            )?;
            tx.execute_batch(super::friends::records::SCHEMA)?;
            // Older databases get the new columns; their clients count as granted.
            add_column(tx, "credentials", "spent_at INTEGER NOT NULL DEFAULT 0")?;
            add_column(tx, "credentials", "invited_by TEXT")?;
            add_column(tx, "clients", "created INTEGER NOT NULL DEFAULT 0")?;
            add_column(tx, "clients", "granted INTEGER NOT NULL DEFAULT 1")?;
            tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS by_pending_client_age
                 ON clients(created) WHERE granted = 0;
                 CREATE TABLE IF NOT EXISTS firm_enrolled (person TEXT PRIMARY KEY NOT NULL);
                 INSERT OR IGNORE INTO firm_enrolled
                    SELECT DISTINCT owner FROM credentials WHERE kind != 'firm-invite';",
            )?;
            let saved = tx
                .query_row("SELECT issuer FROM settings", [], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?;
            match saved {
                Some(saved) if saved != issuer => Err(rusqlite::Error::InvalidQuery),
                Some(_) => Ok(()),
                None => tx
                    .execute("INSERT INTO settings VALUES (?)", [issuer])
                    .map(|_| ()),
            }
        })
    }

    pub fn connection(&self) -> Result<Connection> {
        let conn =
            Connection::open_with_flags(&self.0, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        Ok(conn)
    }

    pub fn write<T>(&self, now: i64, run: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if now != 0 {
            tx.execute("DELETE FROM credentials WHERE expires <= ?", [now])?;
            tx.execute(
                "DELETE FROM clients WHERE granted = 0 AND created <= ?",
                [now - IDLE_CLIENT_SECONDS],
            )?;
        }
        let answer = run(&tx)?;
        tx.commit()?;
        Ok(answer)
    }

    pub fn register_pending(
        tx: &Transaction<'_>,
        id: &str,
        client: &ClientRecord,
        now: i64,
    ) -> Result<bool> {
        // Count and insert under the same immediate transaction. No reliance
        // on forwarded addresses or an in-memory counter reset by a restart.
        let recent = tx.query_row(
            "SELECT count(*) FROM clients WHERE granted = 0 AND created > ?",
            [now - REGISTRATION_WINDOW_SECONDS],
            |row| row.get(0),
        )?;
        if !admits_registration(recent) {
            return Ok(false);
        }
        Self::register(tx, id, client, now, false)?;
        Ok(true)
    }

    pub fn register(
        conn: &Connection,
        id: &str,
        client: &ClientRecord,
        now: i64,
        granted: bool,
    ) -> Result<()> {
        let value = serde_json::to_string(client).map_err(|_| rusqlite::Error::InvalidQuery)?;
        conn.execute(
            "INSERT INTO clients (id, metadata, created, granted) VALUES (?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET metadata=excluded.metadata,
               granted = MAX(granted, excluded.granted)",
            params![id, value, now, granted],
        )?;
        Ok(())
    }

    pub fn client(conn: &Connection, id: &str) -> Result<Option<ClientRecord>> {
        let data = conn
            .query_row("SELECT metadata FROM clients WHERE id = ?", [id], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        data.map(|data| serde_json::from_str(&data).map_err(|_| rusqlite::Error::InvalidQuery))
            .transpose()
    }

    pub fn invite(
        conn: &Connection,
        key: &str,
        person: &str,
        expires: i64,
        browser_allowed: bool,
    ) -> Result<()> {
        Self::retire_firm_invites(conn, person)?;
        let kind = if browser_allowed {
            "person-invite"
        } else {
            "invite"
        };
        conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires) VALUES (?,?,?,'',?)",
            params![hash(key.as_bytes()), kind, person, expires],
        )?;
        Ok(())
    }

    pub fn firm_eligible(conn: &Connection, person: &str) -> Result<bool> {
        conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM firm_enrolled WHERE person = ?)",
            [person],
            |r| r.get(0),
        )
    }

    fn retire_firm_invites(conn: &Connection, person: &str) -> Result<()> {
        conn.execute("INSERT OR IGNORE INTO firm_enrolled VALUES (?)", [person])?;
        conn.execute(
            "DELETE FROM credentials WHERE owner = ? AND kind = ?",
            params![person, FIRM_INVITE],
        )?;
        Ok(())
    }

    pub fn invite_firm(
        conn: &Connection,
        key: &str,
        person: &str,
        issuer: &str,
        expires: i64,
    ) -> Result<bool> {
        if !Self::firm_eligible(conn, person)? {
            return Ok(false);
        }
        // Reissuing replaces a lost link without disclosing the old one.
        conn.execute(
            "DELETE FROM credentials WHERE owner = ? AND kind = ?",
            params![person, FIRM_INVITE],
        )?;
        conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires,invited_by)
             VALUES (?,?,?,'',?,?)",
            params![hash(key.as_bytes()), FIRM_INVITE, person, expires, issuer],
        )?;
        Ok(true)
    }

    pub fn cancel_firm_invite(conn: &Connection, person: &str, key: &str) -> Result<()> {
        conn.execute(
            "DELETE FROM credentials WHERE id = ? AND owner = ? AND kind = ?",
            params![hash(key.as_bytes()), person, FIRM_INVITE],
        )?;
        Ok(())
    }

    pub fn enroll_firm(
        conn: &Connection,
        key: &str,
        now: i64,
        approved: impl FnOnce(&str, &str) -> bool,
    ) -> Result<Option<String>> {
        let invitation = conn.query_row(
            "SELECT owner, invited_by FROM credentials WHERE id = ? AND kind = ? AND expires > ?",
            params![hash(key.as_bytes()), FIRM_INVITE, now],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        ).optional()?;
        let Some((person, issuer)) = invitation else {
            return Ok(None);
        };
        if !Self::firm_eligible(conn, &person)? || !approved(&person, &issuer) {
            return Ok(None);
        }
        Self::retire_firm_invites(conn, &person)?;
        Ok(Some(person))
    }

    pub fn issue_web(conn: &Connection, key: &str, person: &str, expires: i64) -> Result<()> {
        conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires) VALUES (?,?,?,'',?)",
            params![hash(key.as_bytes()), WEB_KIND, person, expires],
        )?;
        Ok(())
    }

    pub fn end_web(conn: &Connection, key: &str) -> Result<()> {
        conn.execute(
            "DELETE FROM credentials WHERE id = ? AND kind = ?",
            params![hash(key.as_bytes()), WEB_KIND],
        )?;
        Ok(())
    }

    pub fn end(conn: &Connection, person: &str) -> Result<()> {
        Self::retire_firm_invites(conn, person)?;
        conn.execute("DELETE FROM credentials WHERE owner = ?", [person])?;
        super::friends::records::cancel(conn, person)
    }

    pub fn owner(conn: &Connection, key: &str, kind: &str, now: i64) -> Result<Option<String>> {
        conn.query_row(
            "SELECT owner FROM credentials WHERE id = ? AND kind = ? AND expires > ?",
            params![hash(key.as_bytes()), kind, now],
            |r| r.get(0),
        )
        .optional()
    }

    pub fn invitation_owner(conn: &Connection, key: &str, now: i64) -> Result<Option<String>> {
        conn.query_row("SELECT owner FROM credentials WHERE id = ? AND kind IN ('person-invite','invite') AND expires > ?",
            params![hash(key.as_bytes()), now], |r| r.get(0)).optional()
    }

    pub fn consume_invitation(
        conn: &Connection,
        key: &str,
        now: i64,
        for_browser: bool,
    ) -> Result<Option<(String, bool)>> {
        conn.query_row(
            "DELETE FROM credentials WHERE id = ? AND expires > ?
             AND (kind = 'person-invite' OR (kind = 'invite' AND NOT ?))
             RETURNING owner, kind = 'person-invite'",
            params![hash(key.as_bytes()), now, for_browser],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    }
}

fn add_column(tx: &Transaction<'_>, table: &str, column: &str) -> Result<()> {
    let name = column.split(' ').next().unwrap_or_default();
    let present = tx
        .prepare(&format!(
            "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?"
        ))?
        .exists([name])?;
    if present {
        return Ok(());
    }
    tx.execute(&format!("ALTER TABLE {table} ADD COLUMN {column}"), [])
        .map(|_| ())
}

#[derive(Serialize, Deserialize)]
struct GrantData {
    redirect: url::Url,
    scope: String,
    // PKCE stores the S256 challenge, never the verifier.
    private: Vec<(String, Option<String>)>,
}

impl GrantData {
    fn from_grant(grant: &Grant) -> Self {
        Self {
            redirect: grant.redirect_uri.clone(),
            scope: grant.scope.to_string(),
            private: grant
                .extensions
                .private()
                .map(|(k, v)| (k.into(), v.map(str::to_owned)))
                .collect(),
        }
    }

    fn grant(self, owner_id: String, client_id: String, expires: i64) -> Option<Grant> {
        let mut extensions = Extensions::new();
        for (key, value) in self.private {
            extensions.set_raw(key, Value::private(value));
        }
        Some(Grant {
            owner_id,
            client_id,
            extensions,
            redirect_uri: self.redirect,
            scope: self.scope.parse().ok()?,
            until: DateTime::from_timestamp(expires, 0)?,
        })
    }
}

/// A view of one SQL transaction for oxide-auth's code and token backends.
#[derive(Clone, Copy)]
pub(super) struct Ledger<'a> {
    pub conn: &'a Connection,
    pub now: i64,
    pub redirect: Option<&'a str>,
}

impl Ledger<'_> {
    fn grant(&self, key: &str, kind: &str) -> Result<Option<Grant>> {
        self.conn.query_row(
            "SELECT owner, client, expires, grant_data FROM credentials WHERE id=? AND kind=? AND expires>?",
            params![hash(key.as_bytes()), kind, self.now],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)),
        ).optional()?.map(|(owner, client, expires, data)| {
            serde_json::from_str::<GrantData>(&data).ok().and_then(|d| d.grant(owner, client, expires))
                .ok_or(rusqlite::Error::InvalidQuery)
        }).transpose()
    }

    fn put(
        &self,
        key: &str,
        kind: &str,
        grant: &Grant,
        expires: i64,
        family: Option<&[u8; 32]>,
    ) -> Result<()> {
        let mut data = GrantData::from_grant(grant);
        if kind == "code" {
            data.private.push((
                "exmanager_redirect".into(),
                self.redirect.map(str::to_owned),
            ));
        }
        let data = serde_json::to_string(&data).map_err(|_| rusqlite::Error::InvalidQuery)?;
        self.conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires,family,grant_data)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                hash(key.as_bytes()),
                kind,
                grant.owner_id,
                grant.client_id,
                expires,
                family,
                data
            ],
        )?;
        if kind == "code" || kind == "access" {
            self.conn.execute(
                "UPDATE clients SET granted = 1 WHERE id = ?",
                [&grant.client_id],
            )?;
        }
        Ok(())
    }

    /// A spent refresh token of this client: within the grace it is made
    /// usable once more (the refresh then spends it again into the same
    /// family); later the whole family ends. Spent hashes stay until expiry
    /// so old tokens remain detectable.
    pub fn end_replayed_family(&self, key: &str, client: &str) -> Result<()> {
        let id = hash(key.as_bytes());
        let spent = self
            .conn
            .query_row(
                "SELECT family, spent_at FROM credentials
                 WHERE id=? AND kind='spent' AND client=? AND expires>?",
                params![id, client, self.now],
                |r| Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        match spent {
            None => {}
            Some((_, at)) if within_grace(at, self.now) => {
                self.conn
                    .execute("UPDATE credentials SET kind='refresh' WHERE id=?", [id])?;
            }
            Some((family, _)) => {
                self.conn.execute(
                    "DELETE FROM credentials WHERE kind IN ('access','refresh') AND family = ?",
                    [family],
                )?;
            }
        }
        Ok(())
    }

    fn pair(
        &self,
        grant: &Grant,
        refresh: String,
        until: i64,
        family: &[u8; 32],
    ) -> Result<IssuedToken> {
        let access = secret().map_err(|_| rusqlite::Error::InvalidQuery)?;
        let expires = (self.now + ACCESS_SECONDS).min(until);
        self.put(&access, "access", grant, expires, Some(family))?;
        self.put(&refresh, "refresh", grant, until, Some(family))?;
        Ok(IssuedToken {
            token: access,
            refresh: Some(refresh),
            token_type: TokenType::Bearer,
            until: DateTime::<Utc>::from_timestamp(expires, 0)
                .ok_or(rusqlite::Error::InvalidQuery)?,
        })
    }
}

impl Authorizer for Ledger<'_> {
    fn authorize(&mut self, grant: Grant) -> std::result::Result<String, ()> {
        let code = secret().map_err(|_| ())?;
        self.put(&code, "code", &grant, self.now + CODE_SECONDS, None)
            .map_err(|_| ())?;
        Ok(code)
    }

    fn extract(&mut self, code: &str) -> std::result::Result<Option<Grant>, ()> {
        let result = self.grant(code, "code").map_err(|_| ())?.filter(|grant| {
            grant
                .extensions
                .private()
                .any(|(k, v)| k == "exmanager_redirect" && v == self.redirect)
        });
        self.conn
            .execute(
                "DELETE FROM credentials WHERE id = ? AND kind = 'code'",
                [hash(code.as_bytes())],
            )
            .map_err(|_| ())?;
        Ok(result)
    }
}

impl Issuer for Ledger<'_> {
    fn issue(&mut self, grant: Grant) -> std::result::Result<IssuedToken, ()> {
        let mut grant = grant;
        grant.extensions = Extensions::new();
        let refresh = secret().map_err(|_| ())?;
        let family = hash(refresh.as_bytes());
        self.pair(&grant, refresh, self.now + REFRESH_SECONDS, &family)
            .map_err(|_| ())
    }

    fn refresh(&mut self, refresh: &str, grant: Grant) -> std::result::Result<RefreshedToken, ()> {
        let key = hash(refresh.as_bytes());
        let family: [u8; 32] = self
            .conn
            .query_row(
                "SELECT family FROM credentials WHERE id=? AND kind='refresh'",
                [key],
                |r| r.get(0),
            )
            .map_err(|_| ())?;
        self.conn
            .execute(
                "UPDATE credentials SET kind='spent',\
                 spent_at = CASE WHEN spent_at = 0 THEN ? ELSE spent_at END WHERE id = ?",
                params![self.now, key],
            )
            .map_err(|_| ())?;
        self.conn
            .execute(
                "DELETE FROM credentials WHERE family=? AND kind='access'",
                [family],
            )
            .map_err(|_| ())?;
        let issued = self
            .pair(
                &grant,
                secret().map_err(|_| ())?,
                self.now + REFRESH_SECONDS,
                &family,
            )
            .map_err(|_| ())?;
        Ok(RefreshedToken {
            token: issued.token,
            refresh: issued.refresh,
            until: issued.until,
            token_type: issued.token_type,
        })
    }

    fn recover_token(&self, token: &str) -> std::result::Result<Option<Grant>, ()> {
        self.grant(token, "access").map_err(|_| ())
    }

    fn recover_refresh(&self, token: &str) -> std::result::Result<Option<Grant>, ()> {
        self.grant(token, "refresh").map_err(|_| ())
    }
}

#[cfg(test)]
mod tests;
