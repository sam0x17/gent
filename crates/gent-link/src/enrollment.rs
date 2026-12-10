//! Code-authenticated invitation delivery over the account service. Cluster
//! joining continues through the existing Noise protocol and durable journals.
mod issuing;
mod joining;
mod storage;
pub use issuing::{AddArgs, add};
pub use joining::join;
pub(crate) use joining::pending;

use crate::{
    auth,
    managed_file::{self, Snapshot},
};
use anyhow::{Context, Result, ensure};
use gent_crypto::pairing::Code;
use gent_daemon::config;
use gent_protocol::service::pairing::LIFETIME;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(crate) fn prompt_code() -> Result<Code> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "enter a node invitation code, or use --code-file PRIVATE_FILE"
    );
    eprint!("Paste the join command, invitation code, or 43-character secret: ");
    io::stderr().flush()?;
    let mut input = Zeroizing::new(String::new());
    io::stdin().lock().take(1025).read_line(&mut input)?;
    ensure!(
        input.len() <= 1024 && input.ends_with('\n'),
        "invalid or incomplete pairing input"
    );
    parse_code_input(&input)
}

fn parse_code_input(input: &str) -> Result<Code> {
    let input = input.trim();
    ensure!(input.len() <= 1024, "pairing input is too long");
    let words: Vec<_> = input.split_ascii_whitespace().collect();
    match words.as_slice() {
        [code] | ["gent", "cluster", "join", code] => Code::parse(code),
        _ => anyhow::bail!("expected a node invitation code or gent cluster join CODE"),
    }
}
