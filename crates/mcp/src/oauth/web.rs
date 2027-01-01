//! A first-party browser session. Its credential kind is never accepted by MCP.

use super::{
    OAuth, browser, now, secret,
    store::{Store, WEB_KIND},
    store_result, valid_secret,
};
use exmanager_core::people::PersonId;
use http::{HeaderMap, HeaderValue, header};
use rusqlite::Connection;
use std::io;

const LIFETIME: i64 = 30 * 24 * 60 * 60;

fn name(secure: bool) -> &'static str {
    if secure {
        "__Host-exmanager-web"
    } else {
        "exmanager-web"
    }
}

fn cookie(secure: bool, key: Option<&str>) -> HeaderValue {
    let extra = if secure { "; Secure" } else { "" };
    let age = if key.is_none() { "; Max-Age=0" } else { "" };
    let key = key.unwrap_or_default();
    let mut value = HeaderValue::from_str(&format!(
        "{}={key}; Path=/; HttpOnly; SameSite=Lax{extra}{age}",
        name(secure)
    ))
    .expect("only server-generated URL-safe secrets become cookies");
    value.set_sensitive(true);
    value
}

fn session_key(secure: bool, headers: &HeaderMap) -> Option<&str> {
    browser_key(name(secure), headers)
}

pub(super) fn browser_key<'a>(name: &str, headers: &'a HeaderMap) -> Option<&'a str> {
    let mut matches = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter_map(|(key, value)| (key == name).then_some(value));
    let first = matches.next().filter(|value| valid_secret(value))?;
    matches.next().is_none().then_some(first)
}

impl OAuth {
    pub(crate) fn web_origin(&self, headers: &HeaderMap) -> bool {
        browser::same_origin(self, headers)
    }

    pub(crate) fn web_login(
        &self,
        invitation: &str,
        headers: &HeaderMap,
        approved: impl FnOnce(&str, &str) -> bool,
    ) -> io::Result<Option<HeaderValue>> {
        let input = invitation.trim();
        let Some(invite) = browser::pasted_key(&format!("{}/signin#", self.issuer()), input)
            .or_else(|| valid_secret(input).then_some(input))
        else {
            return Ok(None);
        };
        let token = secret()?;
        let now = now();
        store_result(self.0.store.write(now, |tx| {
            let person = match Store::consume_invitation(tx, invite, now, true)? {
                Some((person, _)) => person,
                None => match Store::enroll_firm(tx, invite, now, approved)? {
                    Some(person) => person,
                    None => return Ok(None),
                },
            };
            self.start_web(tx, headers, &token, &person, now).map(Some)
        }))
    }

    pub(super) fn start_web(
        &self,
        conn: &Connection,
        headers: &HeaderMap,
        token: &str,
        person: &str,
        now: i64,
    ) -> rusqlite::Result<HeaderValue> {
        let secure = self.issuer().starts_with("https://");
        Store::issue_web(conn, token, person, now + LIFETIME)?;
        if let Some(previous) = session_key(secure, headers) {
            Store::end_web(conn, previous)?;
        }
        Ok(cookie(secure, Some(token)))
    }

    pub(super) fn web_key<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        session_key(self.issuer().starts_with("https://"), headers)
    }

    pub(super) fn web_owner(
        &self,
        conn: &Connection,
        headers: &HeaderMap,
        now: i64,
    ) -> rusqlite::Result<Option<String>> {
        match self.web_key(headers) {
            Some(key) => Store::owner(conn, key, WEB_KIND, now),
            None => Ok(None),
        }
    }

    pub(crate) fn firm_candidates(&self, mut people: Vec<PersonId>) -> io::Result<Vec<PersonId>> {
        let conn = store_result(self.0.store.connection())?;
        people.retain(|person| Store::firm_eligible(&conn, &person.0).unwrap_or(false));
        Ok(people)
    }

    pub(crate) fn web_invite_firm(
        &self,
        person: &PersonId,
        issuer: &PersonId,
    ) -> io::Result<Option<(String, String)>> {
        let key = secret()?;
        let current = now();
        let issued = store_result(self.0.store.write(current, |tx| {
            Store::invite_firm(tx, &key, &person.0, &issuer.0, current + 3600)
        }))?;
        Ok(issued.then(|| (format!("{}/signin#{key}", self.issuer()), key)))
    }

    pub(crate) fn web_cancel_firm_invite(&self, person: &PersonId, key: &str) -> io::Result<()> {
        store_result(
            self.0
                .store
                .write(now(), |tx| Store::cancel_firm_invite(tx, &person.0, key)),
        )
    }

    pub(crate) fn web_person(&self, headers: &HeaderMap) -> io::Result<Option<PersonId>> {
        if self.web_key(headers).is_none() {
            return Ok(None);
        }
        store_result(
            self.0
                .store
                .connection()
                .and_then(|conn| self.web_owner(&conn, headers, now())),
        )
        .map(|person| person.map(PersonId))
    }

    pub(crate) fn web_logout(&self, headers: &HeaderMap) -> io::Result<HeaderValue> {
        let secure = self.issuer().starts_with("https://");
        if let Some(key) = session_key(secure, headers) {
            store_result(self.0.store.write(now(), |tx| Store::end_web(tx, key)))?;
        }
        Ok(cookie(secure, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_well_formed_browser_cookie_is_accepted() {
        let key = "a".repeat(43);
        assert_eq!(name(true), "__Host-exmanager-web");
        let value = cookie(true, Some(&key));
        let text = value.to_str().unwrap();
        assert!(text.contains("HttpOnly") && text.contains("; Secure") && text.contains("Path=/"));
        assert!(cookie(true, None).to_str().unwrap().contains("Max-Age=0"));
        let mut headers = HeaderMap::new();
        assert_eq!(session_key(true, &headers), None);
        let pair = text.split(';').next().unwrap();
        headers.insert(header::COOKIE, pair.parse().unwrap());
        assert_eq!(session_key(true, &headers), Some(key.as_str()));
        assert_eq!(session_key(false, &headers), None);
        headers.append(header::COOKIE, pair.parse().unwrap());
        assert_eq!(session_key(true, &headers), None);
    }
}
