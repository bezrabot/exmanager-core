use super::*;
use crate::book::{Book, Change, NewMatter, add, apply, change};
use exmanager_core::matters::{Party, State, Wait};
use exmanager_core::people::PersonId;

const NOW: Millis = 1_798_693_200_000;

fn me() -> PersonId {
    PersonId("test-a".into())
}

fn put(book: &mut Book, id: &str, matter: NewMatter) {
    let edit = add(book, &me(), id.into(), matter).unwrap();
    apply(book, &edit);
}

fn matter(title: &str, within: Option<&str>) -> NewMatter {
    NewMatter {
        title: title.into(),
        within: within.map(Into::into),
        ..Default::default()
    }
}

fn sample() -> Book {
    let mut book = Book::default();
    let other = Party::Person(PersonId("test-b".into()));
    put(&mut book, "p", matter("Dacha", None));
    put(
        &mut book,
        "a",
        NewMatter {
            needed_by: Some(other.clone()),
            due: Some(NOW + 3 * 86_400_000),
            source: Some("https://example.test/m".into()),
            ..matter("Send the plan", Some("p"))
        },
    );
    put(
        &mut book,
        "b",
        NewMatter {
            waits_for: vec![Wait::Matter(exmanager_core::matters::MatterId("a".into()))],
            ..matter("Buy boards", Some("p"))
        },
    );
    put(
        &mut book,
        "c",
        NewMatter {
            doer: Some(other),
            ..matter("Sign the paper", Some("p"))
        },
    );
    put(&mut book, "l", matter("Потом", Some("p")));
    put(&mut book, "i", matter("Grow melons", Some("l")));
    put(&mut book, "d", matter(r#"<&"'>"#, None));
    let edit = change(
        &book,
        &me(),
        "d",
        Change {
            state: Some(State::Done),
            ..Change::default()
        },
    )
    .unwrap();
    apply(&mut book, &edit);
    book
}

fn show(tab: Tab) -> String {
    let page = Page::new(&sample(), &me(), NOW);
    matters(tab, &page, NOW, 180, |_| Some("rev".into()))
}

#[test]
fn today_puts_the_nearest_due_first_and_folds_ideas() {
    let html = show(Tab::Today);
    assert!(html.contains("<h1>2 дела на вас</h1>"), "{html}");
    let first = html.find("card first").unwrap();
    assert!(first < html.find("Send the plan").unwrap());
    assert!(html.contains("через 3 дня") && html.contains("ждёт test-b"));
    assert!(html.contains("Идеи на потом · 1") && html.contains("Grow melons"));
    assert!(!html.contains("Sign the paper"));
    assert!(html.contains("/page/close") && !html.contains("<script") && !html.contains("style="));
}

#[test]
fn projects_show_the_tree_with_its_progress() {
    let html = show(Tab::Project);
    assert!(html.contains("<span>0 из 3</span>"), "{html}");
    assert!(html.contains("class=wait") && html.contains("Отдельные дела"));
    assert!(html.contains("&lt;&amp;&quot;&#39;&gt;") && html.contains(" done\""));
}

#[test]
fn people_show_both_sides() {
    let html = show(Tab::Waiting);
    assert!(
        html.contains("test-b вам") && html.contains("Вы: test-b"),
        "{html}"
    );
}

#[test]
fn card_and_project_tree_only_show_visible_relationships() {
    let mut book = sample();
    put(&mut book, "branch", matter("Prepare garden", Some("p")));
    put(&mut book, "open-child", matter("Mark beds", Some("branch")));
    put(
        &mut book,
        "done-child",
        matter("Measure plot", Some("branch")),
    );
    let other = PersonId("test-b".into());
    let hidden = add(
        &book,
        &other,
        "hidden-id".into(),
        matter("Hidden title", None),
    )
    .unwrap();
    apply(&mut book, &hidden);
    // Links may be loaded from files even when their other end is private.
    use exmanager_core::matters::MatterId;
    for m in &mut book.matters {
        match m.id.0.as_str() {
            "p" => m.within = Some(MatterId("hidden-id".into())),
            "branch" => {
                m.waits_for = ["a", "hidden-id"]
                    .map(|id| Wait::Matter(MatterId(id.into())))
                    .to_vec()
            }
            "done-child" => m.state = State::Done,
            "b" => m.waits_for.push(Wait::Matter(MatterId("branch".into()))),
            "hidden-id" => {
                m.within = Some(MatterId("branch".into()));
                m.waits_for.push(Wait::Matter(MatterId("branch".into())));
            }
            _ => {}
        }
    }

    let page = Page::new(&book, &me(), NOW);
    let tree = matters(Tab::Project, &page, NOW, 180, |_| Some("rev".into()));
    assert!(tree.contains("<details class=branch") && tree.contains("<ul class=branches>"));
    assert!(tree.contains("ждёт: Send the plan"));
    assert!(tree.contains("href=\"/?tab=project&amp;matter=branch\">Prepare garden</a>"));

    let card = card(Tab::Project, &page, "branch", NOW, 180, |_| {
        Some("rev".into())
    })
    .unwrap();
    assert!(card.contains("aria-label=\"Путь к делу\"") && card.contains(">Dacha</a>"));
    for (heading, title) in [
        ("Сначала", "Send the plan"),
        ("Внутри · 1 из 2", "Measure plot"),
        ("Потом откроется", "Buy boards"),
    ] {
        let section = card
            .split_once(heading)
            .unwrap()
            .1
            .split("</section>")
            .next()
            .unwrap();
        assert!(section.contains(title), "{heading}: {section}");
    }
    assert!(card.contains("Это дело ждёт") && card.contains("Mark beds"));
    assert!(card.contains(">Закрыть дело</button>") && card.contains("value=\"rev\""));
    assert!(card.contains("href=\"/?tab=project\">К списку</a>"));
    assert!(card.contains("matter=done-child"));
    for html in [tree, card] {
        assert!(!html.contains("Hidden title") && !html.contains("hidden-id"));
        assert!(!html.contains("<script") && !html.contains("style="));
    }
}
