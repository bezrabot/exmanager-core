use super::*;
use crate::book::{add, apply, change, Book, Change, NewMatter};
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
    let page = Page::new(&sample(), &me(), NOW).unwrap();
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
    assert!(html.contains("<b>Dacha</b><span>0 из 3</span>"), "{html}");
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
