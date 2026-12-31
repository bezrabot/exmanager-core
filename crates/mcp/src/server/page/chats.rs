//! Chat consent is rendered only in the first-party person's session.

use super::{Web, command, render::escape};
use crate::book::Refusal;
use crate::messages::{Chats, NEW_CATEGORY};
use axum::extract::{Form, State};
use axum::response::Response;
use http::HeaderMap;
use serde::Deserialize;
use std::fmt::Write;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Yes,
    No,
    SetYes,
    SetNo,
    Forget,
    Undo,
}

#[derive(Deserialize)]
pub(super) struct Edit {
    #[serde(default)]
    id: String,
    #[serde(default)]
    category: String,
    action: Action,
}

fn invalid() -> Refusal {
    Refusal::Invalid("invalid or stale chat choice".into())
}

fn apply(chats: &mut Chats, edit: &Edit) -> Result<&'static str, Refusal> {
    let id = edit.id.trim();
    let category = edit.category.trim();
    if !matches!(edit.action, Action::Undo)
        && (id.is_empty() || id.len() > 512 || id.chars().any(char::is_control))
    {
        return Err(invalid());
    }
    match edit.action {
        Action::Yes | Action::No => {
            let yes = matches!(edit.action, Action::Yes);
            let current = chats
                .chats
                .iter()
                .find(|chat| chat.id == id)
                .ok_or_else(invalid)?;
            if let Some(read) = current.read {
                // A retry is fine, but an obsolete question cannot change consent.
                if read != yes || current.category != category {
                    return Err(invalid());
                }
            } else {
                chats.decide(id, yes, category)?;
            }
            Ok("/")
        }
        Action::SetYes | Action::SetNo => {
            chats.decide(id, matches!(edit.action, Action::SetYes), category)?;
            Ok("/?tab=settings")
        }
        Action::Forget => {
            chats.forget(id);
            Ok("/?tab=settings")
        }
        Action::Undo => {
            chats.undo_control();
            Ok("/?tab=settings")
        }
    }
}

pub(super) async fn edit(
    State(web): State<Web>,
    headers: HeaderMap,
    Form(edit): Form<Edit>,
) -> Response {
    command(web, headers, move |opened| {
        let before = opened.chats()?;
        let mut after = before.clone();
        let target = apply(&mut after, &edit)?;
        if after != before {
            opened.keep_chats(&after)?;
        }
        Ok(target)
    })
    .await
}

pub(super) fn questions(chats: &Chats) -> String {
    let mut html = String::new();
    for chat in chats.chats.iter().filter(|chat| chat.read.is_none()) {
        let id = escape(&chat.id);
        let category = escape(if chat.category.is_empty() {
            NEW_CATEGORY
        } else {
            &chat.category
        });
        let _ = write!(
            html,
            r#"<section class="panel"><h2>Разрешить чтение нового чата <code>{id}</code>?</h2>
<p>До вашего согласия ExManager не читает сообщения из этого чата. Разрешайте чтение только с согласия участников.</p>
<form method=post action="/page/chats">
<input type=hidden name=id value="{id}">
<label>Категория <input name=category value="{category}" required></label>
<button name=action value=yes>Да</button> <button name=action value=no>Нет</button>
</form></section>"#
        );
    }
    html
}

pub(super) fn manage(chats: Option<&Chats>) -> String {
    let Some(chats) = chats else {
        return "<section class=panel><h2>Чаты</h2><p>Откройте личную папку, чтобы управлять чатами.</p></section>".into();
    };
    let mut html = String::from("<section class=panel><h2>Чаты</h2><ul>");
    for chat in &chats.chats {
        let status = match chat.read {
            Some(true) => "Чтение разрешено",
            Some(false) => "Чтение запрещено",
            None => "Ожидает решения",
        };
        let category = if chat.category.is_empty() {
            NEW_CATEGORY
        } else {
            &chat.category
        };
        let _ = write!(
            html,
            "<li><code>{}</code> — {}. {status}.</li>",
            escape(&chat.id),
            escape(category)
        );
    }
    html.push_str(r#"</ul>
<p>Здесь можно добавить чат, изменить решение или убрать чат из списка по его идентификатору. После удаления при новом сообщении ExManager спросит разрешение снова. Разрешайте чтение только с согласия участников.</p>
<form method=post action="/page/chats">
<label>Идентификатор чата <input name=id maxlength=512 required></label>
<label>Категория <input name=category value="Новые"></label>
<button name=action value=set_yes>Разрешить чтение</button>
<button name=action value=set_no>Запретить чтение</button>
<button name=action value=forget>Убрать из списка</button>
</form>"#);
    if chats.can_undo_control() {
        html.push_str(
            r#"<form method=post action="/page/chats">
<button name=action value=undo>Отменить последнее изменение списка чатов</button>
</form>"#,
        );
    }
    html.push_str("</section>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::Gate;

    #[test]
    fn one_question_per_pending_chat_and_safe_management() {
        let mut chats = Chats::default();
        assert_eq!(chats.gate("<invented>"), Gate::Undecided { ask: true });
        assert_eq!(chats.gate("<invented>"), Gate::Undecided { ask: false });
        assert_eq!(
            questions(&chats)
                .matches("Разрешить чтение нового чата")
                .count(),
            1
        );
        assert!(questions(&chats).contains("&lt;invented&gt;"));
        let mut edit = Edit {
            id: "<invented>".into(),
            category: "Учебные".into(),
            action: Action::No,
        };
        apply(&mut chats, &edit).unwrap();
        assert_eq!(chats.gate("<invented>"), Gate::Refused);
        assert!(questions(&chats).is_empty());
        edit.action = Action::Yes;
        assert!(apply(&mut chats, &edit).is_err());
        assert!(manage(Some(&chats)).contains("Учебные"));
        assert!(!manage(Some(&chats)).contains("<invented>"));
        assert!(manage(None).contains("Откройте личную папку"));
    }
}
