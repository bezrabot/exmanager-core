//! Local OAuth administrator and the loopback HTTP server.

use exmanager_core::people::PersonId;
use exmanager_mcp::{book::Book, callers::OAuth};
use std::io;
use std::path::Path;
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: exmanager-mcp serve | invite PERSON-ID | revoke PERSON-ID \
                     --auth-dir DIR --issuer ORIGIN [--port N] [--ttl SECONDS] [--cimd HTTPS-URL]";

enum Command {
    Serve,
    Invite(PersonId),
    Revoke(PersonId),
}

struct Args {
    command: Command,
    dir: String,
    issuer: String,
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
    let mut cimd = Vec::new();
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.as_str() {
            "--auth-dir" if dir.is_none() => dir = Some(value),
            "--issuer" if issuer.is_none() => issuer = Some(value),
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
    Some(Args {
        command,
        dir: dir?,
        issuer: issuer?,
        port: port.unwrap_or(8730),
        ttl: ttl.unwrap_or(3600),
        cimd,
    })
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let args = parse(std::env::args().skip(1)).ok_or_else(|| io::Error::other(USAGE))?;
    let oauth = OAuth::open(Path::new(&args.dir), &args.issuer, &args.cimd)?;
    match args.command {
        Command::Invite(person) => {
            use io::Write as _;
            writeln!(io::stdout().lock(), "{}", oauth.invite(&person, args.ttl)?)
        }
        Command::Revoke(person) => oauth.revoke(&person),
        Command::Serve => {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
            eprintln!("ExManager MCP on http://{}/mcp", listener.local_addr()?);
            let stop = CancellationToken::new();
            let on_signal = stop.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                on_signal.cancel();
            });
            exmanager_mcp::server::serve(listener, Book::default(), oauth, stop).await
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
        let serve =
            parse("serve --issuer http://localhost --auth-dir /tmp/auth --port 42").unwrap();
        assert_eq!(serve.port, 42);
        assert!(
            parse("revoke account --issuer http://localhost --auth-dir /tmp/auth --ttl 1")
                .is_none()
        );
        assert!(parse("--tokens /tmp/old").is_none());
    }
}
