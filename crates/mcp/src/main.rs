//! Local commands and the loopback HTTP server.

mod voice_cli;

mod meeting_cli;
mod messages_cli;

use exmanager_core::people::PersonId;
use exmanager_mcp::{callers::OAuth, files::Files};
use std::io;
use std::path::Path;
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: exmanager-mcp serve --data FOLDER [--port N] [--cimd HTTPS-URL] | \
                     invite PERSON-ID [--ttl SECONDS] | revoke PERSON-ID; \
                     all require --auth-dir DIR --issuer ORIGIN. For chats and messages: exmanager-mcp chats | \
                     message-intake. For recordings and meetings: exmanager-mcp voice-intake | meeting-intake";

enum Command {
    Serve,
    Invite(PersonId),
    Revoke(PersonId),
}

struct Args {
    command: Command,
    dir: String,
    issuer: String,
    data: Option<String>,
    port: u16,
    ttl: u32,
    cimd: Vec<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let command = match args.next()?.as_str() {
        "serve" => Command::Serve,
        "invite" => Command::Invite(PersonId(args.next()?)),
        "revoke" => Command::Revoke(PersonId(args.next()?)),
        _ => return None,
    };
    let (mut dir, mut issuer, mut port, mut ttl) = (None, None, None, None);
    let mut data = None;
    let mut cimd = Vec::new();
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.as_str() {
            "--auth-dir" if dir.is_none() => dir = Some(value),
            "--issuer" if issuer.is_none() => issuer = Some(value),
            "--data" if matches!(command, Command::Serve) && data.is_none() => data = Some(value),
            "--port" if matches!(command, Command::Serve) && port.is_none() => {
                port = Some(value.parse().ok()?)
            }
            "--ttl" if matches!(command, Command::Invite(_)) && ttl.is_none() => {
                ttl = Some(value.parse().ok()?)
            }
            "--cimd" if matches!(command, Command::Serve) => cimd.push(value),
            _ => return None,
        }
    }
    if matches!(command, Command::Serve) && data.is_none() {
        return None;
    }
    Some(Args {
        command,
        dir: dir?,
        issuer: issuer?,
        data,
        port: port.unwrap_or(8730),
        ttl: ttl.unwrap_or(3600),
        cimd,
    })
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args
        .peek()
        .is_some_and(|command| command == "message-intake")
    {
        args.next();
        return messages_cli::intake(args).await;
    }
    if args.peek().is_some_and(|command| command == "chats") {
        args.next();
        return messages_cli::chats(args);
    }
    if args
        .peek()
        .is_some_and(|command| command == "meeting-intake")
    {
        args.next();
        return meeting_cli::run(args).await;
    }
    if args.peek().is_some_and(|command| command == "voice-intake") {
        args.next();
        return voice_cli::run(args).await;
    }
    let args = parse(args).ok_or_else(|| io::Error::other(USAGE))?;
    let oauth = OAuth::open(Path::new(&args.dir), &args.issuer, &args.cimd)?;
    match args.command {
        Command::Invite(person) => {
            use io::Write as _;
            writeln!(io::stdout().lock(), "{}", oauth.invite(&person, args.ttl)?)
        }
        Command::Revoke(person) => oauth.revoke(&person),
        Command::Serve => {
            let inviters: Vec<_> = std::env::var("EXMANAGER_FRIEND_INVITERS")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let oauth = if inviters.is_empty() {
                oauth
            } else {
                let helper = std::env::var_os("EXMANAGER_FRIEND_VAULT_HELPER")
                    .ok_or_else(|| io::Error::other("set EXMANAGER_FRIEND_VAULT_HELPER"))?;
                oauth.with_friend_registration(helper.into(), inviters)?
            };
            let data = args
                .data
                .as_deref()
                .ok_or_else(|| io::Error::other(USAGE))?;
            let files = Files::open(Path::new(data))?;
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
            eprintln!("ExManager MCP on http://{}/mcp", listener.local_addr()?);
            let stop = CancellationToken::new();
            let on_signal = stop.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                on_signal.cancel();
            });
            exmanager_mcp::server::serve(listener, files, oauth, stop).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_commands_and_relevant_flags_are_accepted() {
        let parse = |s: &str| super::parse(s.split_whitespace().map(str::to_owned));
        let invitation =
            parse("invite account --issuer http://localhost --auth-dir /tmp/auth").unwrap();
        assert!(matches!(invitation.command, Command::Invite(PersonId(id)) if id == "account"));
        assert_eq!(invitation.ttl, 3600);
        let serve = parse(
            "serve --issuer http://localhost --auth-dir /tmp/auth --data /tmp/data --port 42",
        )
        .unwrap();
        assert_eq!(serve.port, 42);
        assert!(parse("serve --issuer http://localhost --auth-dir /tmp/auth").is_none());
        assert!(
            parse("revoke account --issuer http://localhost --auth-dir /tmp/auth --ttl 1")
                .is_none()
        );
        assert!(parse("--tokens /tmp/old").is_none());
    }
}
