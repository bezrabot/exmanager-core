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
    (Tab::Project, "/?tab=project", "Проекты"),
    (Tab::Waiting, "/?tab=waiting", "Люди"),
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
        let current = if tab == item { heading = title; " aria-current=page" } else { "" };
        let _ = write!(nav, r#"<a href="{href}"{current}>{title}</a>"#);
    }
    let notice = match notice {
        Notice::None => "",
        Notice::Closed => "<p role=status>Дело закрыто.</p>",
        Notice::ClosedWithSteps => "<p role=status>Дело закрыто. В нём остались открытые шаги.</p>",
        Notice::Undone => "<p role=status>Последнее изменение отменено.</p>",
        Notice::Saved => "<p role=status>Настройки сохранены.</p>",
    };
    let warning = if warning { "<p role=status>Часть данных недоступна. Откройте дела через MCP.</p>" } else { "" };
    document(&format!(
        r#"<header><div class="logo"><i></i>ExManager</div><nav aria-label="Разделы">{nav}</nav><a class="gear" href="/?tab=settings" aria-label="Настройки">⚙</a></header><h1>{heading}</h1>{notice}{warning}{body}"#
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
    let visible: Vec<_> = page.0.iter().filter(|row| match tab {
        Tab::Today => row.matter.state == "open" && row.matter.open_sub_matters == 0,
        Tab::Project => true,
        Tab::Waiting => row.matter.state == "open" && (row.promise.is_some() || !row.waits.is_empty()),
        Tab::Settings => false,
    }).collect();
    let mut list = String::new();
    if tab == Tab::Today {
        let _ = write!(list, "<p class=big>{} дел на вас</p><p class=sub>Сегодня</p>", visible.len());
    }
    if tab == Tab::Project { list.push_str("<h2>Проекты</h2>"); }
    if tab == Tab::Waiting { list.push_str("<h2>Люди</h2>"); }
    list.push_str("<section class=card>");
    for (index, row) in visible.iter().enumerate() {
        let matter = &row.matter;
        let title = escape(&matter.title);
        let class = format!("row p{}", index % 3 + 1);
        let _ = write!(list, r#"<div class="{class}"><form method=post action="/page/close">"#);
        if tab == Tab::Today && let Some(revision) = revision(&matter.id) {
            let _ = write!(list, r#"<input type=hidden name=id value="{}"><input type=hidden name=revision value="{}"><button class="ck" aria-label="Закрыть дело: {title}"></button>"#, escape(&matter.id), escape(&revision));
        } else { list.push_str("<span class=ck aria-hidden=true></span>"); }
        list.push_str("</form><div><div class=t>"); list.push_str(&title); list.push_str("</div><div class=meta>");
        if let Some(at) = matter.due { let _ = write!(list, "<span class=due>до {}</span>", date(at, offset_min)); }
        if let Some((needed_by, _)) = &row.promise { let _ = write!(list, "<span>Ждёт {}</span>", escape(needed_by)); }
        if tab == Tab::Project && !matter.path.is_empty() { let path = matter.path.iter().map(|step| escape(&step.title)).collect::<Vec<_>>().join(" / "); let _ = write!(list, "<span>{path}</span>"); }
        for wait in &row.waits { let _ = write!(list, "<span>{}</span>", escape(wait)); }
        list.push_str("</div></div></div>");
    }
    list.push_str("</section>");
    if visible.is_empty() { return format!("<section class=one><p class=card>Здесь пока нет дел.</p></section>"); }
    format!("<section class=one>{list}</section>")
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
    fn today_is_one_column_without_the_old_owes_block() {
        let html = dashboard(Tab::Today, Notice::None, false, "<p>Сегодня</p>");
        assert!(html.contains("Люди"));
        assert!(!html.contains("Кто кого ждёт"));
        assert!(!html.contains("who owes whom"));
    }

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
