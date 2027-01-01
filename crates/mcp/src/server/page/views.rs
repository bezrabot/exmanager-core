//! The three lists of the page: today, projects, people. Pure.

use super::model::{Page, Row, Tab};
use super::render::{escape, source};
use super::words;
use exmanager_core::Millis;
use std::fmt::Write;

struct Ctx<'a, F: Fn(&str) -> Option<String>> {
    page: &'a Page,
    tab: Tab,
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

    fn link(&self, id: &str, title: &str) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("tab", self.tab.query())
            .append_pair("matter", id)
            .finish();
        format!(
            r#"<a class=t href="/?{}">{}</a>"#,
            escape(&query),
            escape(title)
        )
    }

    fn close_form(&self, row: &Row, on_card: bool) -> Option<String> {
        if !is_open(row) {
            return None;
        }
        let revision = (self.revision)(&row.matter.id)?;
        let button = if on_card {
            "<button>Закрыть дело</button>".into()
        } else {
            format!(
                r#"<button class=ck aria-label="Закрыть дело: {}"></button>"#,
                escape(&row.matter.title)
            )
        };
        Some(format!(
            r#"<form method=post action="/page/close"><input type=hidden name=id value="{}"><input type=hidden name=revision value="{}">{button}</form>"#,
            escape(&row.matter.id),
            escape(&revision)
        ))
    }

    fn row(&self, row: &Row, project: bool) -> String {
        let matter = &row.matter;
        let done = if is_open(row) { "" } else { " done" };
        let mut html = format!(r#"<div class="row p{}{done}">"#, self.colour(row));
        if let Some(form) = self.close_form(row, false) {
            html.push_str(&form);
        } else {
            let mark = match matter.state {
                "done" => "✓",
                "dropped" => "—",
                _ => "",
            };
            let _ = write!(html, "<span class=ck>{mark}</span>");
        }
        let _ = write!(
            html,
            "<div>{}<div class=meta>",
            self.link(&matter.id, &matter.title)
        );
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
        rows.iter().map(|row| self.row(row, false)).collect()
    }

    fn today(&self) -> String {
        let mine = self
            .page
            .rows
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
                self.row(first, false)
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

    fn branches(&self, root: &Row) -> String {
        // Use an explicit stack: a project may have any number of levels.
        enum Node<'a> {
            Row(&'a Row),
            EndBranch,
        }
        let mut html = String::new();
        let mut pending = vec![Node::Row(root)];
        while let Some(node) = pending.pop() {
            match node {
                Node::EndBranch => html.push_str("</ul></details></li>"),
                Node::Row(row) => {
                    let _ = write!(html, "<li>{}", self.row(row, true));
                    if row.children.is_empty() {
                        html.push_str("</li>");
                        continue;
                    }
                    let summary = if is_later_title(&row.matter.title) {
                        "Идеи на потом"
                    } else {
                        "Внутри"
                    };
                    let open = if is_later_title(&row.matter.title) {
                        ""
                    } else {
                        " open"
                    };
                    let _ = write!(
                        html,
                        "<details class=branch{open}><summary>{summary} · {}</summary><ul class=branches>",
                        row.children.len()
                    );
                    pending.push(Node::EndBranch);
                    pending.extend(
                        row.children
                            .iter()
                            .rev()
                            .filter_map(|id| self.page.row(id))
                            .map(Node::Row),
                    );
                }
            }
        }
        html
    }

    fn projects(&self) -> String {
        let mut cards = String::new();
        let mut single = String::new();
        for (place, root) in self.roots.iter().enumerate() {
            let Some(root_row) = self.page.row(root) else {
                continue;
            };
            if root_row.children.is_empty() {
                single.push_str(&self.row(root_row, true));
                continue;
            }
            // «Потом» is a folder of ideas, not a step of the project.
            let (done, total) = self
                .page
                .rows
                .iter()
                .filter(|r| r.matter.id != *root && root_of(r).0 == *root && !is_later(r))
                .fold((0, 0), |(done, total), r| {
                    (done + usize::from(r.matter.state == "done"), total + 1)
                });
            let _ = write!(
                cards,
                r#"<section class=card><div class=phead><div class=pline><b>Ход проекта</b><span>{done} из {total}</span></div>{}</div><ul class=tree>{}</ul></section>"#,
                bar(done, total, place % 3 + 1),
                self.branches(root_row)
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

    fn card(&self, row: &Row) -> String {
        let matter = &row.matter;
        let mut html = format!(
            r#"<article class="one matter-card"><a class=back href="/?tab={}">К списку</a>"#,
            self.tab.query()
        );
        if !matter.path.is_empty() {
            html.push_str(r#"<ol class=crumbs aria-label="Путь к делу">"#);
            for step in &matter.path {
                let _ = write!(html, "<li>{}</li>", self.link(&step.id, &step.title));
            }
            html.push_str("</ol>");
        }
        let _ = write!(html, "<h1>{}</h1>", escape(&matter.title));
        if let Some(source_link) = &matter.source {
            html.push_str(&source(source_link));
        }
        let before: Vec<_> = row
            .prerequisites
            .iter()
            .filter_map(|id| self.page.row(id))
            .collect();
        let children: Vec<_> = row
            .children
            .iter()
            .filter_map(|id| self.page.row(id))
            .collect();
        let done = children.iter().filter(|r| r.matter.state == "done").count();
        let after: Vec<_> = self
            .page
            .rows
            .iter()
            .filter(|r| r.prerequisites.contains(&matter.id))
            .collect();
        for (heading, empty, rows, action) in [
            ("Сначала".into(), "Нет связанных дел.", before, None),
            (
                format!("Внутри · {done} из {}", children.len()),
                "Нет вложенных дел.",
                children,
                Some(("within", "+ шаг внутри")),
            ),
            (
                "Потом откроется".into(),
                "Другие дела не ждут это дело.",
                after,
                Some(("waits_for", "+ что сделать после")),
            ),
        ] {
            let _ = write!(html, "<section><h2>{heading}</h2>");
            if rows.is_empty() {
                let _ = write!(html, "<p class=sub>{empty}</p>");
            } else {
                if heading == "Сначала" {
                    html.push_str("<p class=sub>Это дело ждёт перечисленные ниже дела.</p>");
                } else if heading == "Потом откроется" {
                    html.push_str("<p class=sub>У этих дел могут быть и другие условия.</p>");
                }
                let _ = write!(html, "<div class=card>{}</div>", self.rows(&rows));
            }
            if let Some((field, label)) = action {
                html.push_str(&super::create::link(
                    self.tab,
                    Some((field, &matter.id)),
                    label,
                ));
            }
            html.push_str("</section>");
        }
        if let Some(form) = self.close_form(row, true) {
            html.push_str(&form);
        } else if matter.state == "done" {
            html.push_str("<p class=sub>Дело закрыто.</p>");
        } else if matter.state == "dropped" {
            html.push_str("<p class=sub>Дело отменено.</p>");
        }
        html.push_str("</article>");
        html
    }

    fn people(&self) -> String {
        let open: Vec<&Row> = self
            .page
            .rows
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

impl<'a, F: Fn(&str) -> Option<String>> Ctx<'a, F> {
    fn new(tab: Tab, page: &'a Page, now: Millis, offset_min: i32, revision: F) -> Self {
        let roots = page
            .rows
            .iter()
            .filter(|r| r.matter.path.is_empty())
            .map(|r| r.matter.id.as_str())
            .collect();
        Self {
            page,
            tab,
            roots,
            now,
            offset_min,
            revision,
        }
    }
}

pub(super) fn card(
    tab: Tab,
    page: &Page,
    id: &str,
    now: Millis,
    offset_min: i32,
    revision: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let row = page.row(id)?;
    Some(Ctx::new(tab, page, now, offset_min, revision).card(row))
}

pub(super) fn matters(
    tab: Tab,
    page: &Page,
    now: Millis,
    offset_min: i32,
    revision: impl Fn(&str) -> Option<String>,
) -> String {
    let ctx = Ctx::new(tab, page, now, offset_min, revision);
    match tab {
        Tab::Today => ctx.today(),
        Tab::Project => ctx.projects(),
        Tab::Waiting => ctx.people(),
        Tab::Firm | Tab::Settings => String::new(),
    }
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;
