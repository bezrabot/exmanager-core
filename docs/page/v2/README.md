# Page design v2 (owner rejected the first page as ugly, 31.12). Build exactly this.

Styles: replace src style.css with docs/page/v2/style.css. No scripts, no inline style attributes (CSP): colours by class p1..p3, one per top matter in order; bars are inline SVG with a width attribute.

Header: logo "ExManager" with a square mark; pill tabs "Сегодня", "Проекты", "Люди" (bottom bar on phones); a gear link to settings. Sign-out and "undo" move into settings.

Row (everywhere): a round button on the left closes the matter (same POST as today, with revision), title, one meta line: due pill (only if due), person avatar letter + "ждёт NAME", project dot + short top-matter title. No repeated paths, no "Дело закрыто" text in rows.

Today: h1 "N дел на вас"; line with weekday and date. The open ready matter with the nearest due goes first in a highlighted card. Then "Обещано NAME" (needed_by is someone else), then "Ваше". Matters under a matter titled "Потом" are folded into <details> "Идеи на потом · N" and not counted. Right column (desktop only its second card): "Кто кому должен": per person two counts with bars on one scale; then the nearest due thing others owe you. On phones the right column goes below.

Projects: one card per top matter in a two-column grid: title, "done из total", progress bar, open rows (first 4, rest in <details> "Ещё N дел"), done in <details> "Сделано · N", ideas folded.

People (was "Кто кого ждёт"): per person two cards "NAME вам" and "Вы NAME" with counts, bars on one scale, rows (first 6, rest folded). Plain waits (dates, answers, other matters) stay as a meta line on the row.

Empty, error, login and settings screens use the same card, type and buttons.
Accept: pictures at 1180 and 390 px, light and dark, with invented data, sent to claude-exmanager before merging.
