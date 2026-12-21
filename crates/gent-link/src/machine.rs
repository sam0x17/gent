//! Human-only confirmation. Never interpret MCP frames, a pipe, or a
//! redirected script as permission to take over another machine.
use crate::{Cli, Command, DaemonCommand, display};
use anyhow::{Result, ensure};
use gent_daemon::machine::{self, Mode};
use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
};

pub(crate) async fn proceed(cli: &Cli, root: &Path) -> Result<bool> {
    if matches!(
        &cli.command,
        Some(
            Command::Desktop(_)
                | Command::Daemon {
                    command: Some(DaemonCommand::Run)
                }
                | Command::Completions { .. }
                | Command::Hooks { .. }
                | Command::Integration {
                    command: crate::integration::Command::ClaudeWakeGuard { .. }
                }
        )
    ) {
        return Ok(true);
    }
    if !root.join("network-choice.json").try_exists()? {
        return Ok(true);
    }
    gent_daemon::recovery::ensure_active(root)?;
    let home = crate::node_home::resolve(root, cli.context.as_deref())?;
    let Some(choice) = machine::paused(&home)? else {
        return Ok(true);
    };
    if cli.json
        || matches!(cli.command, Some(Command::Mcp { .. }))
        || !io::stdin().is_terminal()
        || !io::stderr().is_terminal()
    {
        ensure!(
            matches!(
                cli.command,
                Some(
                    Command::Version
                        | Command::Clean
                        | Command::Update { .. }
                        | Command::Doctor(_)
                        | Command::Daemon { .. }
                )
            ),
            "Gent is passive on this machine. Run gent in a terminal to choose the active machine."
        );
        return Ok(true);
    }
    let Some(answer) = ask(&mut io::stdin().lock(), &mut io::stderr().lock(), &choice)? else {
        return Ok(false);
    };
    if !machine::answer(&home, choice.prompt, answer)? {
        eprintln!("This machine will stay passive.");
        return Ok(false);
    }
    eprintln!("Activating Gent on this machine…");
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if machine::current(&home)?.is_none() && home.join("daemon.sock").exists() {
            break;
        }
        ensure!(
            machine::paused(&home)?.is_none(),
            "The active machine changed. Run gent again to confirm."
        );
    }
    Ok(true)
}

fn ask(
    input: &mut impl BufRead,
    out: &mut impl Write,
    choice: &machine::Choice,
) -> Result<Option<&'static str>> {
    let name = display::visible(&choice.name);
    if choice.mode == Mode::Pending {
        writeln!(out, "Another machine is active as {name}.")?;
    } else {
        writeln!(out, "Gent is passive on this machine.")?;
    }
    writeln!(
        out,
        "Choosing yes moves the network connection here. Choosing no keeps this machine passive."
    )?;
    loop {
        write!(
            out,
            "Should this machine be the active network node for {name}? Type yes or no  "
        )?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        match line.trim() {
            "yes" => return Ok(Some("yes")),
            "no" => return Ok(Some("no")),
            _ => writeln!(out, "Please type yes or no in full.")?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_requires_full_answers_and_has_no_default() {
        let choice:machine::Choice=serde_json::from_value(serde_json::json!({
            "name":"work-node","mode":"passive","node":"local","cluster":"cluster","other":uuid::Uuid::new_v4(),
            "prompt":uuid::Uuid::new_v4(),"at":0
        })).unwrap();
        let mut buf = Vec::new();
        assert_eq!(
            ask(&mut &b"y\n\nn\nno\n"[..], &mut buf, &choice).unwrap(),
            Some("no")
        );
        assert_eq!(
            String::from_utf8(buf)
                .unwrap()
                .matches("for work-node?")
                .count(),
            4
        );
        assert_eq!(
            ask(&mut &b"yes\n"[..], &mut Vec::new(), &choice).unwrap(),
            Some("yes")
        );
        assert_eq!(
            ask(&mut &b"\n"[..], &mut Vec::new(), &choice).unwrap(),
            None
        );
    }
}
