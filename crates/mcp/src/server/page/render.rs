//! Server-rendered, same-origin HTML. No scripts or client-side matter store.

use super::model::Tab;
use crate::files::preferences::Preferences;
use serde::Deserialize;
use std::fmt::Write;

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Notice {
    #[default]
    None,
    Created,
    Closed,
    ClosedWithSteps,
    Undone,
    Saved,
}

const TABS: [(Tab, &str, &str); 4] = [
    (Tab::Today, "/", "Сегодня"),
    (Tab::Project, "/?tab=project", "Проекты"),
    (Tab::Waiting, "/?tab=waiting", "Люди"),
    (Tab::Firm, "/?tab=firm", "Команда"),
];

pub(super) fn escape(text: &str) -> String {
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
    let credentials = crate::oauth::account::SIGN_IN;
    document(&format!(
        r#"<h1>Вход в ExManager</h1><section class="panel narrow">
{credentials}
<p>Для первого входа или восстановления доступа вставьте личную ссылку-приглашение. Она действует только один раз.</p>{error}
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
    for (item, href, title) in TABS {
        let current = if tab == item {
            " aria-current=page"
        } else {
            ""
        };
        let _ = write!(nav, r#"<a href="{href}"{current}>{title}</a>"#);
    }
    let notice = match notice {
        Notice::None => "",
        Notice::Created => {
            r#"<div class=created><p role=status>Дело создано.</p><form method=post action="/page/undo"><button class=quiet>Отменить последнее изменение</button></form></div>"#
        }
        Notice::Closed => "<p role=status>Дело закрыто.</p>",
        Notice::ClosedWithSteps => "<p role=status>Дело закрыто. В нём остались открытые шаги.</p>",
        Notice::Undone => "<p role=status>Последнее изменение отменено.</p>",
        Notice::Saved => "<p role=status>Настройки сохранены.</p>",
    };
    let warning = if warning {
        "<p role=status>Часть данных недоступна. Откройте дела через MCP.</p>"
    } else {
        ""
    };
    let create = super::create::link(tab, None, "+ Новое дело");
    document(&format!(
        r#"<header><div class="logo"><i></i>ExManager</div><nav aria-label="Разделы">{nav}</nav>{create}<a class="gear" href="/?tab=settings" aria-label="Настройки">⚙</a></header>{notice}{warning}{body}"#
    ))
}

pub(super) fn source(link: &str) -> String {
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

fn time(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

const ACCOUNT: &str = r#"<div class=account><a href="/account">Способы входа</a><form method=post action="/page/undo"><button class=quiet>Отменить последнее изменение</button></form><form method=post action="/page/sign-out"><button class=quiet>Выйти</button></form></div>"#;

pub(super) fn settings(preferences: Option<&Preferences>) -> String {
    let Some(p) = preferences else {
        return format!(
            "<section class=one><p class=panel>Откройте личную папку, чтобы прочитать или изменить настройки.</p>{ACCOUNT}</section>"
        );
    };
    format!(
        r#"<section class=one><h1>Настройки</h1><section class=panel><h2>Напоминания</h2>
<form method=post action="/page/settings">
<label>Смещение от UTC в минутах <input name=offset_min type=number min=-720 max=840 value="{}" required></label>
<label>Не беспокоить с <input name=quiet_start type=time value="{}" required></label>
<label>Не беспокоить до <input name=quiet_end type=time value="{}" required></label>
<p>Если время начала и конца совпадает, тихих часов нет.</p>
<label>Не больше напоминаний в день <input name=max_per_day type=number min=0 max=100 value="{}" required></label>
<button>Сохранить</button></form></section>{ACCOUNT}</section>"#,
        p.offset_min,
        time(p.quiet_start_min),
        time(p.quiet_end_min),
        p.max_per_day
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_has_tabs_and_a_gear() {
        let html = dashboard(Tab::Today, Notice::Closed, false, "");
        assert!(
            html.contains("Проекты")
                && html.contains("Команда")
                && html.contains("Люди")
                && html.contains("class=\"gear\"")
        );
        assert!(html.contains("Дело закрыто.") && !html.contains("<script"));
    }

    #[test]
    fn sources_logins_and_settings_are_safe() {
        assert!(source("javascript:alert(1)").is_empty());
        assert!(source("https://example.test/?a=b&c=d").contains("&amp;"));
        assert!(login(Some("<oops>")).contains("&lt;oops&gt;"));
        assert!(!problem("<oops>").contains("<oops>"));
        assert_eq!(time(8 * 60 + 30), "08:30");
        assert!(settings(Some(&Preferences::default())).contains("22:00"));
        assert!(!settings(None).contains("<input"));
        assert!(settings(None).contains("/page/sign-out") && settings(None).contains("/page/undo"));
    }
}
