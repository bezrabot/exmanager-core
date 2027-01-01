//! Use the existing owner-indexed ledger so revoke works even after a binary rollback.
use super::super::hash;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::Serialize;

pub(super) const PASSKEY: &str = "passkey";
pub(super) const PASSWORD: &str = "password";
pub(super) const ENROLL: &str = "passkey-enroll";
pub(super) const LOGIN: &str = "passkey-login";
const ATTEMPT: &str = "password-attempt";
const WINDOW: i64 = 60;
const PER_PERSON: i64 = 5;
const GLOBAL: i64 = 30;

pub(super) fn id(kind: &str, key: &[u8]) -> [u8; 32] {
    hash(&[kind.as_bytes(), b"\0", key].concat())
}

pub(super) fn json(data: &impl Serialize) -> Result<String> {
    serde_json::to_string(data).map_err(|_| rusqlite::Error::InvalidQuery)
}

pub(super) fn put(
    conn: &Connection,
    kind: &str,
    key: &[u8],
    owner: &str,
    expires: i64,
    data: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO credentials (id,kind,owner,client,expires,grant_data) VALUES (?, ?, ?, '', ?, ?)
         ON CONFLICT(id) DO UPDATE SET grant_data=excluded.grant_data
         WHERE credentials.owner=excluded.owner AND credentials.kind=excluded.kind",
        params![id(kind, key), kind, owner, expires, data],
    )
    .and_then(|n| if n == 1 { Ok(()) } else { Err(rusqlite::Error::InvalidQuery) })
}

pub(super) fn get(
    conn: &Connection,
    kind: &str,
    key: &[u8],
    owner: &str,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT grant_data FROM credentials WHERE id=? AND kind=? AND owner=?",
        params![id(kind, key), kind, owner],
        |r| r.get(0),
    )
    .optional()
}

pub(super) fn take(
    conn: &Connection,
    kind: &str,
    key: &[u8],
    now: i64,
) -> Result<Option<(String, String)>> {
    conn.query_row(
        "DELETE FROM credentials WHERE id=? AND kind=? AND expires>? RETURNING owner,grant_data",
        params![id(kind, key), kind, now],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

pub(super) fn passkeys(
    conn: &Connection,
    owner: &str,
) -> Result<Vec<webauthn_rs::prelude::Passkey>> {
    let mut statement =
        conn.prepare("SELECT grant_data FROM credentials WHERE owner=? AND kind=?")?;
    statement
        .query_map(params![owner, PASSKEY], |row| {
            let data: String = row.get(0)?;
            serde_json::from_str(&data).map_err(|_| rusqlite::Error::InvalidQuery)
        })?
        .collect()
}

pub(super) fn remove(conn: &Connection, owner: &str, kinds: &[&str]) -> Result<()> {
    for kind in kinds {
        conn.execute(
            "DELETE FROM credentials WHERE owner=? AND kind=?",
            params![owner, kind],
        )?;
    }
    Ok(())
}

pub(super) fn attempt(conn: &Connection, person: &str, now: i64) -> Result<bool> {
    // At most GLOBAL Argon2 checks in a minute across processes and invented names.
    // The global row uses an empty owner; actual sign-in IDs are never empty.
    let count = |owner: &str| -> Result<i64> {
        Ok(conn
            .query_row(
                "SELECT spent_at FROM credentials WHERE id=? AND kind=? AND expires>?",
                params![id(ATTEMPT, owner.as_bytes()), ATTEMPT, now],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    };
    if !admits_attempt(count(person)?, count("")?) {
        return Ok(false);
    }
    for owner in [person, ""] {
        conn.execute(
            "INSERT INTO credentials (id,kind,owner,client,expires,spent_at) VALUES (?, ?, ?, '', ?, 1)
             ON CONFLICT(id) DO UPDATE SET spent_at=spent_at+1",
            params![id(ATTEMPT, owner.as_bytes()), ATTEMPT, owner, now + WINDOW],
        )?;
    }
    Ok(true)
}

fn admits_attempt(person: i64, total: i64) -> bool {
    person < PER_PERSON && total < GLOBAL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_separates_passwords_from_other_records() {
        assert_ne!(id(PASSKEY, b"invented"), id(PASSWORD, b"invented"));
        assert_ne!(id(PASSKEY, b"invented"), hash(b"invented"));
    }

    #[test]
    fn either_budget_stops_attempts() {
        assert!(admits_attempt(4, 29));
        assert!(!admits_attempt(5, 29));
        assert!(!admits_attempt(4, 30));
    }
}
