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
const ACCESS_SECONDS: i64 = 10 * 60;
const REFRESH_SECONDS: i64 = 30 * 24 * 60 * 60;
const CODE_SECONDS: i64 = 90;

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
        }
        let answer = run(&tx)?;
        tx.commit()?;
        Ok(answer)
    }

    pub fn register(conn: &Connection, id: &str, client: &ClientRecord) -> Result<()> {
        let value = serde_json::to_string(client).map_err(|_| rusqlite::Error::InvalidQuery)?;
        conn.execute("INSERT INTO clients VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET metadata=excluded.metadata",
            params![id, value])?;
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

    pub fn invite(conn: &Connection, key: &str, person: &str, expires: i64) -> Result<()> {
        conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires) VALUES (?,'invite',?,'',?)",
            params![hash(key.as_bytes()), person, expires],
        )?;
        Ok(())
    }

    pub fn end(conn: &Connection, person: &str) -> Result<()> {
        conn.execute("DELETE FROM credentials WHERE owner = ?", [person])?;
        Ok(())
    }

    pub fn owner(conn: &Connection, key: &str, kind: &str, now: i64) -> Result<Option<String>> {
        conn.query_row(
            "SELECT owner FROM credentials WHERE id = ? AND kind = ? AND expires > ?",
            params![hash(key.as_bytes()), kind, now],
            |r| r.get(0),
        )
        .optional()
    }

    pub fn consume_invitation(conn: &Connection, key: &str, now: i64) -> Result<Option<String>> {
        conn.query_row("DELETE FROM credentials WHERE id = ? AND kind = 'invite' AND expires > ? RETURNING owner",
            params![hash(key.as_bytes()), now], |r| r.get(0)).optional()
    }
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
            "INSERT INTO credentials VALUES (?, ?, ?, ?, ?, ?, ?)",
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
        Ok(())
    }

    pub fn end_replayed_family(&self, key: &str, client: &str) -> Result<()> {
        // Keep the spent hashes until expiry so old refresh tokens stay detectable.
        self.conn.execute(
            "DELETE FROM credentials WHERE kind IN ('access','refresh') AND family = (
               SELECT family FROM credentials WHERE id=? AND kind='spent' AND client=? AND expires>?
             )",
            params![hash(key.as_bytes()), client, self.now],
        )?;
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
        let (family, until): ([u8; 32], i64) = self
            .conn
            .query_row(
                "SELECT family, expires FROM credentials WHERE id=? AND kind='refresh'",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| ())?;
        self.conn
            .execute("UPDATE credentials SET kind='spent' WHERE id = ?", [key])
            .map_err(|_| ())?;
        self.conn
            .execute(
                "DELETE FROM credentials WHERE family=? AND kind='access'",
                [family],
            )
            .map_err(|_| ())?;
        let issued = self
            .pair(&grant, secret().map_err(|_| ())?, until, &family)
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
