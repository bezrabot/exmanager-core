//! Write methods run in the OAuth store's immediate transaction.
use http::StatusCode;
use rusqlite::{Connection, OptionalExtension, Result, params};

const REQUEST_SECONDS: i64 = 900;
const REQUEST_WINDOW: i64 = 60;
const APPROVAL_WINDOW: i64 = 86_400;
const REQUEST_LIMIT: i64 = 5;
const PENDING_LIMIT: i64 = 30;
const APPROVAL_LIMIT: i64 = 5;

pub(in crate::oauth) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS friend_requests (
        browser BLOB PRIMARY KEY NOT NULL,
        code TEXT UNIQUE NOT NULL,
        oauth_request BLOB NOT NULL,
        created INTEGER NOT NULL,
        expires INTEGER NOT NULL,
        inviter TEXT,
        reserved INTEGER,
        ready INTEGER NOT NULL DEFAULT 0,
        claimed INTEGER NOT NULL DEFAULT 0,
        cancelled INTEGER NOT NULL DEFAULT 0
    );";

fn can_request(recent: i64, unconfirmed: i64) -> bool {
    recent < REQUEST_LIMIT && unconfirmed < PENDING_LIMIT
}

fn can_approve(recent: i64) -> bool {
    recent < APPROVAL_LIMIT
}

pub(super) fn start(
    conn: &Connection,
    browser: &[u8; 32],
    code: &str,
    query: &[u8; 32],
    now: i64,
) -> Result<StatusCode> {
    conn.execute(
        "DELETE FROM friend_requests WHERE expires <= ? AND coalesce(reserved, 0) <= ?",
        params![now, now - APPROVAL_WINDOW],
    )?;
    let (recent, pending) = conn.query_row(
        "SELECT count(*) FILTER (WHERE created > ?1),
                count(*) FILTER (WHERE expires > ?2 AND ready = 0 AND cancelled = 0)
         FROM friend_requests",
        params![now - REQUEST_WINDOW, now],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !can_request(recent, pending) {
        return Ok(StatusCode::TOO_MANY_REQUESTS);
    }
    conn.execute(
        "INSERT INTO friend_requests (browser,code,oauth_request,created,expires)
         VALUES (?,?,?,?,?)",
        params![browser, code, query, now, now + REQUEST_SECONDS],
    )?;
    Ok(StatusCode::OK)
}

pub(super) enum Reservation {
    Forbidden,
    Missing,
    Limited,
    Ready,
    Run,
}

pub(super) fn reserve(
    conn: &Connection,
    code: &str,
    inviter: &str,
    now: i64,
) -> Result<Reservation> {
    let found = conn
        .query_row(
            "SELECT inviter, ready FROM friend_requests
         WHERE code = ? AND expires > ? AND cancelled = 0",
            params![code, now],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?;
    match found {
        None => return Ok(Reservation::Missing),
        Some((Some(owner), _)) if owner != inviter => return Ok(Reservation::Missing),
        Some((Some(_), true)) => return Ok(Reservation::Ready),
        Some((Some(_), false)) => return Ok(Reservation::Run),
        Some((None, _)) => {}
    }
    let recent = conn.query_row(
        "SELECT count(*) FROM friend_requests WHERE inviter = ? AND reserved > ?",
        params![inviter, now - APPROVAL_WINDOW],
        |r| r.get(0),
    )?;
    if !can_approve(recent) {
        return Ok(Reservation::Limited);
    }
    conn.execute(
        "UPDATE friend_requests SET inviter = ?, reserved = ? WHERE code = ?",
        params![inviter, now, code],
    )?;
    Ok(Reservation::Run)
}

pub(super) fn complete(conn: &Connection, code: &str, now: i64) -> Result<bool> {
    conn.execute(
        "UPDATE friend_requests SET ready = 1
         WHERE code = ? AND inviter IS NOT NULL AND expires > ? AND cancelled = 0",
        params![code, now],
    )
    .map(|changed| changed == 1)
}

pub(super) fn claim(
    conn: &Connection,
    browser: &[u8; 32],
    query: &[u8; 32],
    now: i64,
) -> Result<Option<String>> {
    conn.query_row(
        "UPDATE friend_requests SET claimed = 1
         WHERE browser = ? AND oauth_request = ? AND expires > ?
           AND ready = 1 AND claimed = 0 AND cancelled = 0
         RETURNING 'friend-' || code",
        params![browser, query, now],
        |r| r.get(0),
    )
    .optional()
}

pub(in crate::oauth) fn cancel(conn: &Connection, person: &str) -> Result<()> {
    if let Some(code) = person.strip_prefix("friend-") {
        conn.execute(
            "UPDATE friend_requests SET cancelled = 1 WHERE code = ?",
            [code],
        )?;
    }
    conn.execute(
        "UPDATE friend_requests SET cancelled = 1 WHERE inviter = ? AND claimed = 0",
        [person],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_approval_limits_are_independent() {
        assert!(can_request(4, 29));
        assert!(!can_request(5, 0));
        assert!(!can_request(0, 30));
        assert!(can_approve(4));
        assert!(!can_approve(5));
    }
}
