# ExManager

An assistant that remembers every matter: who promised what to whom, by when, and what is waiting for what. It reads the chats you allow, reminds people in time (people outside your firm too), and hands work to agents.

**State: local prototype.** The Rust workspace contains the core rules, a local Markdown store and a [loopback MCP server with invitation sign-in](docs/sign-in.md). The MCP server can be installed on a server from GitHub Actions: `deploy/exmanager.sh install` ([how](docs/sign-in.md#on-a-server)).

- People and groups. Whether somebody is an employee or a counterparty follows from their memberships, so nobody is entered twice.
- Matters of any depth. Whether one is a promise or external follows from who does it and who needs it.
- One occasion, one message: several agents may write to a person, but each thing is said once.
- A [Markdown file store](docs/design.md#memory-and-privacy) for matters, people and groups, with undo.

How it will work: [docs/design.md](docs/design.md). What the owner asked for: [WISHES.md](WISHES.md). Rules for agents: [AGENTS.md](AGENTS.md).

```sh
cargo test
```

## License

[GNU AGPL 3.0](LICENSE). If you run a changed version as a service, offer its source to the users of that service.
