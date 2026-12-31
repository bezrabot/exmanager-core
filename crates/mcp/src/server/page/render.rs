//! Server-rendered, same-origin HTML. No scripts or client-side matter store.

use super::model::{Page, Tab, date};
use crate::files::preferences::Preferences;
use serde::Deserialize;
use std::fmt::Write;

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Notice {
    #[default]
    None,
    Closed,
    ClosedWithSteps,
    Undone,
    Saved,
}

const TABS: [(Tab, &str, &str); 4] = [
    (Tab::Today, "/", "Сегодня"),
    (Tab::Project, "/?tab=project", "По проекту"),
    (Tab::Waiting, "/?tab=waiting", "Кто кого ждёт"),
    (Tab::Settings, "/?tab=settings", "Настройки"),
];

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn document(body: &str) -> String {
    format!(
        r#"<!doctype html><html lang="ru"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Дела — ExManager</title>
<link rel="stylesheet" href="/page.css"></head><body><main>{body}</main></body></html>"#
    )
}

pub(super) fn login(error: Option<&str>) -> String {
    let error = error.map_or_else(String::new, |text| {
        format!("<p role=alert>{}</p>", escape(text))
    });
    document(&format!(
        r#"<h1>Вход в ExManager</h1><section class="panel narrow">
<p>Вставьте личную ссылку-приглашение. Она действует только один раз.</p>{error}
<form method=post action="/page/sign-in">
<label>Ссылка-приглашение <input type=password name=invitation required maxlength=2048 autocomplete=off></label>
<button type=submit>Войти</button></form></section>"#
    ))
}

pub(super) fn problem(text: &str) -> String {
    document(&format!(
        "<h1>ExManager</h1><section class=panel><p role=alert>{}</p><a href=\"/\">Вернуться к делам</a></section>",
        escape(text)
    ))
}

pub(super) fn dashboard(tab: Tab, notice: Notice, warning: bool, body: &str) -> String {
    let mut nav = String::new();
    let mut heading = "";
    for (item, href, title) in TABS {
        let current = if tab == item {
            heading = title;
            " aria-current=page"
        } else {
            ""
        };
        let _ = write!(nav, r#"<a href="{href}"{current}>{title}</a>"#);
    }
    let notice = match notice {
        Notice::None => "",
        Notice::Closed => "<p role=status>Дело закрыто.</p>",
        Notice::ClosedWithSteps => "<p role=status>Дело закрыто. В нём остались открытые шаги.</p>",
        Notice::Undone => "<p role=status>Последнее изменение отменено.</p>",
        Notice::Saved => "<p role=status>Настройки сохранены.</p>",
    };
    let warning = if warning {
        "<p role=status>Часть данных недоступна или одно из прошлых изменений не удалось применить. Проверьте личную папку или откройте дела через MCP.</p>"
    } else {
        ""
    };
    document(&format!(
        r#"<header><strong>ExManager</strong><form method=post action="/page/sign-out"><button>Выйти</button></form></header>
<nav aria-label="Виды дел">{nav}</nav><h1>{heading}</h1>{notice}{warning}{body}
<footer><form method=post action="/page/undo"><button>Отменить последнее изменение</button></form></footer>"#
    ))
}

fn source(link: &str) -> String {
    if url::Url::parse(link).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    }) {
        format!(
            r#"<p><a href="{}" rel="noreferrer">Открыть источник</a></p>"#,
            escape(link)
        )
    } else {
        String::new()
    }
}

pub(super) fn matters(
    tab: Tab,
    page: &Page,
    offset_min: i32,
    revision: impl Fn(&str) -> Option<String>,
) -> String {
    let mut list = String::new();
    for row in &page.0 {
        let matter = &row.matter;
        let show = match tab {
            Tab::Today => row.can_start,
            Tab::Project => true,
            Tab::Waiting => {
                matter.state == "open" && (row.promise.is_some() || !row.waits.is_empty())
            }
            Tab::Settings => false,
        };
        if !show {
            continue;
        }
        let title = escape(&matter.title);
        let depth = if tab == Tab::Project {
            matter.path.len().min(4)
        } else {
            0
        };
        let _ = write!(
            list,
            r#"<li class="matter depth-{depth}"><div><strong>{title}</strong>"#
        );
        if !matter.path.is_empty() {
            let path = matter
                .path
                .iter()
                .map(|step| escape(&step.title))
                .collect::<Vec<_>>()
                .join(" / ");
            let _ = write!(list, "<p>{path}</p>");
        }
        let state = match matter.state {
            "done" => Some("Дело закрыто."),
            "dropped" => Some("Дело снято."),
            _ => None,
        };
        if let Some(state) = state {
            let _ = write!(list, "<p>{state}</p>");
        }
        if let Some(at) = matter.due {
            let _ = write!(list, "<p>Срок: {}.</p>", date(at, offset_min));
        }
        if tab == Tab::Waiting {
            if let Some((needed_by, doer)) = &row.promise {
                let _ = write!(
                    list,
                    "<p>Кто ждёт: {}. Кто делает: {}.</p>",
                    escape(needed_by),
                    escape(doer)
                );
            }
            for wait in &row.waits {
                let _ = write!(list, "<p>{}</p>", escape(wait));
            }
            if let Some(link) = &matter.source {
                list.push_str(&source(link));
            }
        }
        list.push_str("</div>");
        if tab == Tab::Today
            && let Some(revision) = revision(&matter.id)
        {
            let _ = write!(
                list,
                r#"<form method=post action="/page/close"><input type=hidden name=id value="{}">
<input type=hidden name=revision value="{}"><button aria-label="Закрыть дело: {title}">Закрыть</button></form>"#,
                escape(&matter.id),
                escape(&revision)
            );
        }
        list.push_str("</li>");
    }
    if list.is_empty() {
        let empty = match tab {
            Tab::Today => "Сейчас нет дел, за которые можно взяться.",
            Tab::Waiting => "Нет открытых ожиданий.",
            _ => "Здесь пока нет дел.",
        };
        format!("<p class=panel>{empty}</p>")
    } else {
        format!("<ul class=panel>{list}</ul>")
    }
}

fn time(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub(super) fn settings(preferences: Option<&Preferences>) -> String {
    let Some(p) = preferences else {
        return "<p class=panel>Откройте личную папку, чтобы прочитать или изменить настройки.</p>"
            .into();
    };
    format!(
        r#"<section class="panel narrow"><h2>Напоминания</h2>
<form method=post action="/page/settings">
<label>Смещение от UTC в минутах <input name=offset_min type=number min=-720 max=840 value="{}" required></label>
<label>Не беспокоить с <input name=quiet_start type=time value="{}" required></label>
<label>Не беспокоить до <input name=quiet_end type=time value="{}" required></label>
<p>Если время начала и конца совпадает, тихих часов нет.</p>
<label>Не больше напоминаний в день <input name=max_per_day type=number min=0 max=100 value="{}" required></label>
<button>Сохранить</button></form></section>"#,
        p.offset_min,
        time(p.quiet_start_min),
        time(p.quiet_end_min),
        p.max_per_day
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Book, NewMatter, add, apply};
    use exmanager_core::people::PersonId;

    #[test]
    fn page_escapes_titles_and_links_and_renders_the_actions_without_script() {
        let person = PersonId("test-a".into());
        let mut book = Book::default();
        let edit = add(
            &book,
            &person,
            "made-up".into(),
            NewMatter {
                title: r#"<&"'>"#.into(),
                ..Default::default()
            },
        )
        .unwrap();
        apply(&mut book, &edit);
        let page = Page::new(&book, &person, 0).unwrap();
        let html = dashboard(
            Tab::Today,
            Notice::Closed,
            false,
            &matters(Tab::Today, &page, 0, |_| Some("rev".into())),
        );
        assert!(html.contains("&lt;&amp;&quot;&#39;&gt;") && html.contains("/page/close"));
        assert!(html.contains("Дело закрыто.") && !html.contains("<script"));
        assert!(source("javascript:alert(1)").is_empty());
        assert!(source("https://example.test/?a=b&c=d").contains("&amp;"));
        assert!(login(Some("<oops>")).contains("&lt;oops&gt;"));
        assert!(!problem("<oops>").contains("<oops>"));
        assert_eq!(time(8 * 60 + 30), "08:30");
        assert!(settings(Some(&Preferences::default())).contains("22:00"));
        assert!(!settings(None).contains("<input"));
    }
}
