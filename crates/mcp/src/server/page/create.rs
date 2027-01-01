//! Translate the phone form into the same private add command used by MCP.

use super::model::Tab;
use super::render::{self, Notice, escape};
use super::{Web, blocking, command, refusal, unavailable};
use crate::book::{self, Book, NewMatter, Refusal};
use crate::views::{PersonView, people};
use axum::Form;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use chrono::NaiveDate;
use exmanager_core::Millis;
use exmanager_core::matters::{MatterId, Party, Wait};
use exmanager_core::people::PersonId;
use http::HeaderMap;
use serde::Deserialize;
use std::fmt::Write;

#[derive(Default, Deserialize)]
pub(super) struct Prefill {
    #[serde(default)]
    tab: Tab,
    within: Option<String>,
    waits_for: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Fields {
    title: String,
    within: Option<String>,
    waits_for: Option<String>,
    doer: Option<String>,
    needed_by: Option<String>,
    due: Option<String>,
}

fn present(field: Option<String>) -> Option<String> {
    field.filter(|s| !s.is_empty())
}

fn deadline(date: &str, offset_min: i32) -> Result<Millis, Refusal> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_milli_opt(23, 59, 59, 999))
        .map(|local| local.and_utc().timestamp_millis() - Millis::from(offset_min) * 60_000)
        .ok_or_else(|| Refusal::Invalid("invalid due date".into()))
}

fn person_choice(id: Option<String>, known: &[PersonView]) -> Result<Option<Party>, Refusal> {
    present(id)
        .map(|id| {
            if known.iter().any(|person| person.id == id) {
                Ok(Party::Person(PersonId(id)))
            } else {
                Err(Refusal::Invalid("unknown person".into()))
            }
        })
        .transpose()
}

impl Fields {
    fn into_matter(self, known: &[PersonView], offset_min: i32) -> Result<NewMatter, Refusal> {
        Ok(NewMatter {
            title: self.title,
            within: present(self.within),
            waits_for: present(self.waits_for)
                .map(|id| Wait::Matter(MatterId(id)))
                .into_iter()
                .collect(),
            doer: person_choice(self.doer, known)?,
            needed_by: person_choice(self.needed_by, known)?,
            due: present(self.due)
                .map(|d| deadline(&d, offset_min))
                .transpose()?,
            ..Default::default()
        })
    }
}

fn options(choices: &[(&str, &str)], selected: Option<&str>, empty: &str) -> String {
    let mut html = format!("<option value=\"\">{empty}</option>");
    for &(id, label) in choices {
        let marker = if Some(id) == selected {
            " selected"
        } else {
            ""
        };
        let _ = write!(
            html,
            r#"<option value="{}"{marker}>{}</option>"#,
            escape(id),
            escape(label)
        );
    }
    html
}

fn form(book: &Book, person: &PersonId, prefill: &Prefill) -> Result<String, Refusal> {
    let Prefill {
        tab,
        within,
        waits_for,
    } = prefill;
    for id in [within, waits_for].into_iter().flatten() {
        book::find_visible(book, person, id)?;
    }
    let mut matters: Vec<_> = book::visible(book, person)
        .map(|matter| (matter.id.0.as_str(), matter.title.as_str()))
        .collect();
    matters.sort_by_key(|&(id, title)| (title, id));
    let known = people(book, person);
    let known: Vec<_> = known
        .iter()
        .filter(|choice| choice.id != person.0)
        .map(|choice| (choice.id.as_str(), choice.name.as_str()))
        .collect();
    let within = options(&matters, within.as_deref(), "Отдельное дело");
    let waits_for = options(&matters, waits_for.as_deref(), "Ничего");
    let parties = options(&known, None, "Я");
    let tab = tab.query();
    Ok(format!(
        r#"<section class="one new-matter"><a class=back href="/?tab={tab}">К списку</a>
<h1>Новое дело</h1><p class=sub>Заполните результат. Остальные поля можно оставить как есть.</p>
<form class=panel method=post action="/page/new?tab={tab}">
<label>Что должно получиться <input name=title type=text required></label>
<label>Внутри какого дела <select name=within>{within}</select></label>
<label>Что должно закончиться сначала <select name=waits_for>{waits_for}</select></label>
<label>Кто делает <select name=doer>{parties}</select></label>
<label>Для кого <select name=needed_by>{parties}</select></label>
<label>Срок <input name=due type=date></label>
<button type=submit>Создать дело</button></form></section>"#
    ))
}

pub(super) fn link(tab: Tab, prefill: Option<(&str, &str)>, label: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("tab", tab.query());
    if let Some((field, id)) = prefill {
        query.append_pair(field, id);
    }
    format!(
        r#"<a class=create-action href="/page/new?{}">{label}</a>"#,
        escape(&query.finish())
    )
}

pub(super) async fn show(
    State(web): State<Web>,
    Query(prefill): Query<Prefill>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let person = match web.oauth.web_person(&headers) {
            Ok(Some(person)) => person,
            Ok(None) => return Redirect::to("/").into_response(),
            Err(_) => return unavailable(),
        };
        let Ok(opened) = web.files.load(&person) else {
            return unavailable();
        };
        match form(&opened.book, &person, &prefill) {
            Ok(body) => Html(render::dashboard(
                prefill.tab,
                Notice::None,
                !opened.warnings.is_empty(),
                &body,
            ))
            .into_response(),
            Err(error) => refusal(error),
        }
    })
    .await
}

pub(super) async fn save(
    State(web): State<Web>,
    Query(selection): Query<super::Selection>,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    command(web, headers, move |opened| {
        let known = people(&opened.book, opened.person);
        let offset = opened.preferences().map_or(0, |p| p.offset_min);
        let new = fields.into_matter(&known, offset)?;
        let id = crate::server::new_id();
        let edit = book::add(&opened.book, opened.person, id.clone(), new)?;
        opened.write(&edit)?;
        Ok(format!(
            "/?tab={}&matter={id}&notice=created",
            selection.tab.query()
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_date_is_end_of_local_day_and_rejects_bad_dates() {
        assert_eq!(deadline("1970-01-01", 180).unwrap(), 75_599_999);
        assert!(deadline("2027-02-29", 0).is_err());
    }

    #[test]
    fn fields_map_to_private_add_input() {
        let fields = Fields {
            title: "Test a paper boat".into(),
            within: Some("".into()),
            waits_for: Some("fold".into()),
            doer: Some("test-doer".into()),
            needed_by: None,
            due: Some("1970-01-01".into()),
        };
        let known = [PersonView {
            id: "test-doer".into(),
            name: "Invented doer".into(),
        }];
        let new = fields.into_matter(&known, 180).unwrap();
        assert_eq!(new.title, "Test a paper boat");
        assert_eq!(new.within, None);
        assert_eq!(new.waits_for, [Wait::Matter(MatterId("fold".into()))]);
        assert_eq!(new.doer, Some(Party::Person(PersonId("test-doer".into()))));
        assert_eq!(new.needed_by, None);
        assert_eq!(new.due, Some(75_599_999));
        assert!(person_choice(Some("unknown".into()), &known).is_err());
    }

    #[test]
    fn choices_and_links_escape_record_data() {
        assert!(
            options(&[("a&b", "<title>")], Some("a&b"), "Нет")
                .contains(r#"value="a&amp;b" selected>&lt;title&gt;"#)
        );
        assert!(
            link(Tab::Today, Some(("within", "a&b")), "+")
                .contains("/page/new?tab=today&amp;within=a%26b")
        );
    }

    #[test]
    fn form_does_not_render_unknown_prefill() {
        let book = Book::default();
        let caller = PersonId("test-caller".into());
        assert!(
            form(&book, &caller, &Prefill::default())
                .unwrap()
                .contains("name=title")
        );
        let missing = Prefill {
            within: Some("missing".into()),
            ..Default::default()
        };
        assert!(matches!(
            form(&book, &caller, &missing),
            Err(Refusal::NotFound(_))
        ));
    }
}
