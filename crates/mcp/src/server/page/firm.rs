//! A team view narrows the ordinary matter view; it never grants access.

use super::model::party;
use super::render::{Notice, dashboard, escape};
use super::{HeaderMap, State, Tab, Web, blocking, problem, unavailable};
use crate::book::{Book, visible};
use crate::files::Opened;
use axum::Form;
use axum::response::{Html, IntoResponse, Redirect, Response};
use exmanager_core::Millis;
use exmanager_core::matters::{Matter, Party, State as MatterState};
use exmanager_core::people::{Directory, Group, GroupId, PersonId, Role, role_in};
use http::StatusCode;
use serde::Deserialize;
use std::fmt::Write;

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Admin => "Администратор",
        Role::Manager => "Руководитель",
        Role::Member => "Сотрудник",
    }
}

fn state_name(state: MatterState) -> &'static str {
    match state {
        MatterState::Open => "В работе",
        MatterState::Done => "Готово",
        MatterState::Dropped => "Снято",
    }
}

/// Directory roles grant roster/administration access, never matter access.
fn roster<'a>(dir: &'a Directory, caller: &PersonId, now: Millis) -> Vec<(&'a Group, Role)> {
    dir.groups
        .iter()
        .filter_map(|group| role_in(dir, caller, &group.id, now).map(|role| (group, role)))
        .collect()
}

fn can_administer(dir: &Directory, caller: &PersonId, target: &PersonId, now: Millis) -> bool {
    if caller == target || !dir.people.iter().any(|p| p.id == *target) {
        return false;
    }
    let mut memberships = dir
        .memberships
        .iter()
        .filter(|m| m.person == *target && m.until.is_none_or(|until| now < until));
    // No browser invitation for outsiders or leaders, or for someone assigned
    // to any other administrator's group (including a future assignment).
    let allowed = |m: &exmanager_core::people::Membership| {
        m.role == Role::Member
            && dir.groups.iter().any(|g| g.id == m.group)
            && role_in(dir, caller, &m.group, now) == Some(Role::Admin)
    };
    memberships.clone().any(|m| m.holds(now)) && memberships.all(allowed)
}

pub(super) fn approve_redemption(web: &Web, person: &str, issuer: &str) -> bool {
    let dir = web.files.directory();
    let person = PersonId(person.into());
    can_administer(&dir, &PersonId(issuer.into()), &person, (web.now)())
        && web.files.firm_signup_approved(&person)
}

pub(super) fn invite_candidates(web: &Web, opened: &Opened<'_>, now: Millis) -> Vec<PersonId> {
    let dir = &opened.book.directory;
    let caller = opened.person;
    let mut candidates = web.files.approved_signups();
    candidates.retain(|person| can_administer(dir, caller, person, now));
    let mut candidates = web.oauth.firm_candidates(candidates).unwrap_or_default();
    candidates.retain(|person| web.files.clean_signup(person));
    candidates
}

fn team_matters<'a>(book: &'a Book, caller: &'a PersonId, now: Millis) -> Vec<&'a Matter> {
    let dir = &book.directory;
    let managed: Vec<&GroupId> = roster(dir, caller, now)
        .into_iter()
        .filter(|(_, role)| *role != Role::Member)
        .map(|(group, _)| &group.id)
        .collect();
    let mut result: Vec<_> = visible(book, caller)
        .filter(|matter| {
            !matter.viewers.is_empty()
                && match &matter.doer {
                    Party::Group(id) => managed.contains(&id),
                    Party::Person(id) => {
                        id == caller
                            || managed
                                .iter()
                                .any(|group| role_in(dir, id, group, now).is_some())
                    }
                }
        })
        .collect();
    result.sort_by_key(|m| (&m.title, &m.id));
    result
}

pub(super) fn view(book: &Book, caller: &PersonId, now: Millis, candidates: &[PersonId]) -> String {
    let mut html =
        String::from("<h1>Команда</h1><section class=panel><h2>Люди, группы и роли</h2>");
    let dir = &book.directory;
    let groups = roster(dir, caller, now);
    if groups.is_empty() {
        html.push_str("<p>У вас нет действующего участия в группе.</p>");
    }
    for (group, role) in groups {
        let _ = write!(
            html,
            "<h3>{}</h3><p>Ваша роль: {}.</p><ul>",
            escape(&group.name),
            role_name(role)
        );
        for person in &dir.people {
            let direct = dir
                .memberships
                .iter()
                .filter(|m| m.person == person.id && m.group == group.id && m.holds(now))
                .map(|m| m.role)
                .max();
            let Some(direct) = direct else { continue };
            let _ = write!(html, "<li>{} — {}", escape(&person.name), role_name(direct));
            if candidates.contains(&person.id) {
                let _ = write!(
                    html,
                    r#"<form method=post action="/page/firm/invite"><input type=hidden name=person value="{}"><button class=quiet>Создать приглашение</button></form>"#,
                    escape(&person.id.0)
                );
            }
            html.push_str("</li>");
        }
        html.push_str("</ul>");
    }
    html.push_str("</section><section class=panel><h2>Кто за что отвечает</h2><p>Здесь только дела, которыми поделились. Личные дела в этот список не входят.</p>");
    let matters = team_matters(book, caller, now);
    if matters.is_empty() {
        html.push_str("<p>Нет доступных дел для этого списка.</p>");
    } else {
        html.push_str("<ul>");
        for matter in matters {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("tab", "firm")
                .append_pair("matter", &matter.id.0)
                .finish();
            let _ = write!(
                html,
                r#"<li><a href="/?{}">{}</a> — {} · {}</li>"#,
                escape(&query),
                escape(&matter.title),
                escape(&party(book, caller, &matter.doer)),
                state_name(matter.state)
            );
        }
        html.push_str("</ul>");
    }
    html.push_str("</section>");
    html
}

fn invitation(name: &str, person: &PersonId, link: &str, key: &str) -> String {
    format!(
        r#"<h1>Приглашение для: {}</h1><section class=panel>
<p>Передайте ссылку только этому человеку. Она действует один час и только один раз. На открывшейся странице нужно выбрать «Открыть дела».</p>
<label>Ссылка-приглашение <input readonly value="{}"></label>
<form method=post action="/page/firm/invite">
<input type=hidden name=person value="{}"><input type=hidden name=cancel value="{}">
<button>Отозвать приглашение</button></form>
<p><a href="/?tab=firm">Вернуться к команде</a></p></section>"#,
        escape(name),
        escape(link),
        escape(&person.0),
        escape(key)
    )
}

#[derive(Deserialize)]
pub(super) struct InviteForm {
    person: String,
    cancel: Option<String>,
}

pub(super) async fn invite(
    State(web): State<Web>,
    headers: HeaderMap,
    Form(form): Form<InviteForm>,
) -> Response {
    blocking(move || {
        let person = match web.oauth.web_person(&headers) {
            Ok(Some(person)) => person,
            Ok(None) => return problem(StatusCode::UNAUTHORIZED, "Войдите в ExManager."),
            Err(_) => return unavailable(),
        };
        let Ok(opened) = web.files.load(&person) else {
            return unavailable();
        };
        let target = PersonId(form.person);
        let dir = &opened.book.directory;
        let denied = || {
            problem(
                StatusCode::NOT_FOUND,
                "Приглашение для этого человека недоступно.",
            )
        };
        if !can_administer(dir, &person, &target, (web.now)()) {
            return denied();
        }
        if let Some(key) = form.cancel {
            return match web.oauth.web_cancel_firm_invite(&target, &key) {
                Ok(()) => Redirect::to("/?tab=firm").into_response(),
                Err(_) => unavailable(),
            };
        }
        if !web.files.firm_signup_approved(&target) {
            return denied();
        }
        match web.oauth.web_invite_firm(&target, &person) {
            Ok(Some((link, key))) => {
                let name = dir
                    .people
                    .iter()
                    .find(|p| p.id == target)
                    .map_or(target.0.as_str(), |p| &p.name);
                Html(dashboard(
                    Tab::Firm,
                    Notice::None,
                    false,
                    &invitation(name, &target, &link, &key),
                ))
                .into_response()
            }
            Ok(None) => denied(),
            Err(_) => unavailable(),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{NewMatter, add, apply};
    use exmanager_core::people::{Membership, Person};

    fn fixture() -> Directory {
        Directory {
            groups: [
                ("root", None),
                ("east", Some("root")),
                ("west", Some("root")),
            ]
            .map(|(id, within)| Group {
                id: GroupId(id.into()),
                name: format!("<{id}>"),
                within: within.map(|parent| GroupId(parent.into())),
            })
            .into(),
            people: ["admin", "manager", "staff"]
                .map(|id| Person {
                    id: PersonId(id.into()),
                    name: format!("<{id}>"),
                    addresses: vec![],
                })
                .into(),
            memberships: [
                ("admin", "east", Role::Admin),
                ("manager", "east", Role::Manager),
                ("staff", "east", Role::Member),
            ]
            .map(|(person, group, role)| Membership {
                person: PersonId(person.into()),
                group: GroupId(group.into()),
                role,
                since: 10,
                until: None,
            })
            .into(),
        }
    }

    #[test]
    fn only_a_current_admin_of_every_assignment_can_invite_a_regular_member() {
        let mut dir = fixture();
        let admin = PersonId("admin".into());
        let manager = PersonId("manager".into());
        let staff = PersonId("staff".into());
        assert!(!can_administer(&dir, &admin, &staff, 9));
        assert!(can_administer(&dir, &admin, &staff, 10));
        assert!(!can_administer(&dir, &manager, &staff, 10));
        assert!(!can_administer(&dir, &admin, &manager, 10));
        dir.memberships.push(Membership {
            person: staff.clone(),
            group: GroupId("west".into()),
            role: Role::Member,
            since: 20,
            until: None,
        });
        assert!(!can_administer(&dir, &admin, &staff, 10));
    }

    #[test]
    fn the_team_view_narrows_visibility_and_escapes_labels_and_links() {
        let manager = PersonId("manager".into());
        let staff = PersonId("staff".into());
        let mut book = Book {
            directory: fixture(),
            ..Book::default()
        };
        let edit = add(
            &book,
            &staff,
            "test&item".into(),
            NewMatter {
                title: "<result>".into(),
                ..NewMatter::default()
            },
        )
        .unwrap();
        apply(&mut book, &edit);
        assert!(team_matters(&book, &manager, 10).is_empty());
        book.matters[0].viewers.insert(manager.clone());
        assert!(team_matters(&book, &manager, 9).is_empty());
        assert_eq!(team_matters(&book, &manager, 10).len(), 1);
        assert_eq!(
            roster(&book.directory, &manager, 10)
                .iter()
                .map(|(g, r)| (g.id.0.as_str(), *r))
                .collect::<Vec<_>>(),
            vec![("root", Role::Member), ("east", Role::Manager)]
        );
        let html = view(&book, &manager, 10, &[]);
        for safe in [
            "&lt;result&gt;",
            "&lt;east&gt;",
            "&lt;staff&gt;",
            "test%26item",
            "В работе",
            "Руководитель",
        ] {
            assert!(html.contains(safe));
        }
        assert!(!html.contains("<west>") && !html.contains("&lt;west&gt;"));
        let invite = invitation("<person>", &staff, "https://example.test/signin#&", "&");
        assert!(invite.contains("&lt;person&gt;") && invite.contains("#&amp;"));
        assert!(!invite.contains("<person>"));
    }
}
