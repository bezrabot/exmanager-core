//! The three lists of the page: today, projects, people. Pure.

use super::model::{Page, Row, Tab};
use super::render::{escape, source};
use super::words;
use exmanager_core::Millis;
use std::fmt::Write;

struct Ctx<'a, F: Fn(&str) -> Option<String>> {
    page: &'a Page,
    /// Ids of the top matters, in order; the place gives the colour.
    roots: Vec<&'a str>,
    now: Millis,
    offset_min: i32,
    revision: F,
}

fn root_of(row: &Row) -> (&str, &str) {
    row.matter
        .path
        .first()
        .map_or((&row.matter.id, &row.matter.title), |step| {
            (&step.id, &step.title)
        })
}

fn is_later_title(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    title == "потом" || title.starts_with("потом:") || title.starts_with("потом.")
}

/// Ideas put off: anything under a matter called «Потом», and that matter.
fn is_later(row: &Row) -> bool {
    is_later_title(&row.matter.title) || row.matter.path.iter().any(|s| is_later_title(&s.title))
}

fn is_open(row: &Row) -> bool {
    row.matter.state == "open"
}

fn avatar(name: &str) -> String {
    let me = name == "Вы";
    let letter = if me {
        "Я".into()
    } else {
        name.chars().take(1).collect::<String>().to_uppercase()
    };
    format!(
        r#"<span class="av{}">{}</span>"#,
        if me { " me" } else { "" },
        escape(&letter)
    )
}

fn bar(part: usize, total: usize, colour: usize) -> String {
    let width = (100 * part).checked_div(total).unwrap_or(0);
    format!(
        r#"<svg class="bar" viewBox="0 0 100 8" preserveAspectRatio="none" role=img aria-label="{part} из {total}"><rect class="bg" width="100" height="8"/><rect class="p{colour}" width="{width}" height="8"/></svg>"#
    )
}

fn fold(title: &str, count: usize, inside: &str) -> String {
    if count == 0 {
        String::new()
    } else {
        format!("<details><summary>{title} · {count}</summary>{inside}</details>")
    }
}

impl<F: Fn(&str) -> Option<String>> Ctx<'_, F> {
    fn colour(&self, row: &Row) -> usize {
        let root = root_of(row).0;
        self.roots.iter().position(|id| *id == root).unwrap_or(0) % 3 + 1
    }

    fn row(&self, row: &Row, indent: usize, project: bool) -> String {
        let matter = &row.matter;
        let title = escape(&matter.title);
        let done = if is_open(row) { "" } else { " done" };
        let mut html = format!(
            r#"<div class="row p{} l{}{done}">"#,
            self.colour(row),
            indent.min(2)
        );
        match (self.revision)(&matter.id).filter(|_| is_open(row)) {
            Some(revision) => {
                let _ = write!(
                    html,
                    r#"<form method=post action="/page/close"><input type=hidden name=id value="{}"><input type=hidden name=revision value="{}"><button class="ck" aria-label="Закрыть дело: {title}"></button></form>"#,
                    escape(&matter.id),
                    escape(&revision)
                );
            }
            None => {
                let mark = if done.is_empty() { "" } else { "✓" };
                let _ = write!(html, "<span class=ck>{mark}</span>");
            }
        }
        let _ = write!(html, "<div><div class=t>{title}</div><div class=meta>");
        if is_open(row) {
            if let Some(at) = matter.due {
                let _ = write!(
                    html,
                    "<span class=due>{}</span>",
                    words::due(at, self.now, self.offset_min)
                );
            }
            if let Some((needed_by, doer)) = &row.promise {
                if row.mine {
                    let _ = write!(
                        html,
                        "<span>{}ждёт {}</span>",
                        avatar(needed_by),
                        escape(needed_by)
                    );
                } else {
                    let _ = write!(html, "<span>{}делает {}</span>", avatar(doer), escape(doer));
                }
            }
            for wait in &row.waits {
                let _ = write!(html, "<span class=wait>{}</span>", escape(wait));
            }
        }
        if !project && !matter.path.is_empty() {
            let _ = write!(
                html,
                "<span><i class=dot></i>{}</span>",
                escape(root_of(row).1)
            );
        }
        html.push_str("</div>");
        if let Some(link) = &matter.source {
            html.push_str(&source(link));
        }
        html.push_str("</div></div>");
        html
    }

    fn rows(&self, rows: &[&Row]) -> String {
        rows.iter().map(|row| self.row(row, 0, false)).collect()
    }

    fn today(&self) -> String {
        let mine = self
            .page
            .0
            .iter()
            .filter(|r| is_open(r) && r.mine && r.matter.open_sub_matters == 0);
        let (later, mut now): (Vec<&Row>, Vec<&Row>) = mine.partition(|r| is_later(r));
        now.sort_by_key(|r| r.matter.due.unwrap_or(Millis::MAX));
        let count = now.len();
        let mut html = format!(
            "<h1>{count} {} на вас</h1><p class=sub>{}.</p>",
            words::plural(count, "дело", "дела", "дел"),
            words::today(self.now, self.offset_min)
        );
        if now.first().is_some_and(|r| r.matter.due.is_some()) {
            let first = now.remove(0);
            let _ = write!(
                html,
                r#"<section class="card first">{}</section>"#,
                self.row(first, 0, false)
            );
        }
        let (promised, own): (Vec<&Row>, Vec<&Row>) = now.into_iter().partition(|r| !r.for_me);
        let mut people: Vec<&str> = promised
            .iter()
            .filter_map(|r| r.promise.as_ref().map(|p| p.0.as_str()))
            .collect();
        people.sort_unstable();
        people.dedup();
        for person in people {
            let theirs: Vec<&Row> = promised
                .iter()
                .filter(|r| r.promise.as_ref().is_some_and(|p| p.0 == person))
                .copied()
                .collect();
            let _ = write!(
                html,
                "<h2>Обещано: {}</h2><section class=card>{}</section>",
                escape(person),
                self.rows(&theirs)
            );
        }
        let ideas = fold("Идеи на потом", later.len(), &self.rows(&later));
        if !own.is_empty() || !ideas.is_empty() {
            let _ = write!(
                html,
                "<h2>Ваше</h2><section class=card>{}{ideas}</section>",
                self.rows(&own)
            );
        }
        if count == 0 && later.is_empty() {
            html.push_str("<p class=card><span class=empty>Сегодня на вас ничего нет.</span></p>");
        }
        format!("<section class=one>{html}</section>")
    }

    fn projects(&self) -> String {
        let mut cards = String::new();
        let mut single = String::new();
        for (place, root) in self.roots.iter().enumerate() {
            let tree: Vec<&Row> = self
                .page
                .0
                .iter()
                .filter(|r| root_of(r).0 == *root)
                .collect();
            let below: Vec<&Row> = tree
                .iter()
                .filter(|r| r.matter.id != *root)
                .copied()
                .collect();
            if below.is_empty() {
                for row in &tree {
                    single.push_str(&self.row(row, 0, true));
                }
                continue;
            }
            let title = root_of(below[0]).1;
            // «Потом» is a folder of ideas, not a step of the project.
            let counted: Vec<&&Row> = below.iter().filter(|r| !is_later(r)).collect();
            let done = counted.iter().filter(|r| !is_open(r)).count();
            let (mut now, mut later, mut ideas) = (String::new(), String::new(), 0);
            for row in &below {
                let indent = row.matter.path.len().saturating_sub(1);
                if is_later(row) {
                    if !is_later_title(&row.matter.title) {
                        later.push_str(&self.row(row, 0, true));
                        ideas += 1;
                    }
                } else {
                    now.push_str(&self.row(row, indent, true));
                }
            }
            let _ = write!(
                cards,
                r#"<section class=card><div class=phead><div class=pline><b>{}</b><span>{done} из {}</span></div>{}</div>{now}{}</section>"#,
                escape(title),
                counted.len(),
                bar(done, counted.len(), place % 3 + 1),
                fold("Идеи на потом", ideas, &later)
            );
        }
        if !single.is_empty() {
            let _ = write!(
                cards,
                "<section class=card><div class=phead><b>Отдельные дела</b></div>{single}</section>"
            );
        }
        if cards.is_empty() {
            cards = "<p class=card><span class=empty>Здесь пока нет дел.</span></p>".into();
        }
        format!("<h1>Проекты</h1><div class=grid>{cards}</div>")
    }

    fn people(&self) -> String {
        let open: Vec<&Row> = self
            .page
            .0
            .iter()
            .filter(|r| is_open(r) && !is_later(r) && r.matter.open_sub_matters == 0)
            .collect();
        // (who is on the other side, whether they owe me) -> matters
        let mut debts: std::collections::BTreeMap<(&str, bool), Vec<&Row>> = Default::default();
        for row in open {
            match &row.promise {
                Some((needed_by, _)) if row.mine => {
                    debts.entry((needed_by, false)).or_default().push(row)
                }
                Some((_, doer)) if row.for_me => debts.entry((doer, true)).or_default().push(row),
                _ => {}
            }
        }
        let most = debts.values().map(Vec::len).max().unwrap_or(0);
        let mut cards = String::new();
        for ((person, owes_me), rows) in &debts {
            let name = escape(person);
            let (title, colour) = if *owes_me {
                (format!("{}{name} вам", avatar(person)), 2)
            } else {
                (format!("{}Вы: {name}", avatar("Вы")), 1)
            };
            let (head, rest) = rows.split_at(rows.len().min(6));
            let _ = write!(
                cards,
                r#"<section class=card><div class=phead><div class=who><span>{title}</span><span class=big>{}</span></div>{}</div>{}{}</section>"#,
                rows.len(),
                bar(rows.len(), most, colour),
                self.rows(head),
                fold("Ещё", rest.len(), &self.rows(rest))
            );
        }
        if cards.is_empty() {
            cards =
                "<p class=card><span class=empty>Никто никому ничего не должен.</span></p>".into();
        }
        format!("<h1>Люди</h1><div class=grid>{cards}</div>")
    }
}

pub(super) fn matters(
    tab: Tab,
    page: &Page,
    now: Millis,
    offset_min: i32,
    revision: impl Fn(&str) -> Option<String>,
) -> String {
    let mut roots: Vec<&str> = Vec::new();
    for row in &page.0 {
        let root = root_of(row).0;
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    let ctx = Ctx {
        page,
        roots,
        now,
        offset_min,
        revision,
    };
    match tab {
        Tab::Today => ctx.today(),
        Tab::Project => ctx.projects(),
        Tab::Waiting => ctx.people(),
        Tab::Settings => String::new(),
    }
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;
