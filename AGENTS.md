# Rules for every agent in this repository

Start with [docs/design.md](docs/design.md) (what we build and why) and [WISHES.md](WISHES.md) (what the owner asked for). The code is young: read it instead of guessing.

## Strict rules

- **Functional core, imperative shell.** Pure functions decide: no files, network, clock, environment or randomness inside; time and settings are arguments. Thin adapters at the edges do the effects.
- **Test first.** A unit test without I/O for every pure function. A bug is first repeated by a failing test at the outer boundary where it was seen, then repaired. As few integration tests as possible, each with its own temporary folder.
- **File size:** aim for up to 600 lines, 800 is the limit, tests included.
- **Undo is built in** from the start: every change of data or version has a way back.
- **One way, not two.** A new variant replaces the old one, and the old code goes in the same PR.
- **Fail open.** In doubt ask the person and go on once they confirm, or go on with a clear warning. Exceptions: other people's private data and secrets stay closed.
- **Nothing goes to a real person outside without a yes.** The watcher of a matter confirms the first letter to a new counterparty; only they can allow later ones for good.
- **Nobody sees another person's private matters**, administrators and the server's owner included. Every new record is private until its owner shares it.
- **Keep it small.** The previous ExManager sank in its size: 189 tools and about 80,000 lines without tests. A new ability is added only when the one before it is used every day. What an agent can do through its own tools is not built here.
- **No secrets, names, addresses or real conversations in the repository**, tests and issues included: it is meant to become public. Test data is invented.

## Working

- Rust, edition 2024. Before a push: `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- A PR says whose wish it serves and what the user gets. At most three review rounds; green and finished PRs are merged.
- The owner states a wish: add it to WISHES.md in the same turn.
- Write code and agent texts in English. What the owner reads is in Russian, in plain full sentences.
