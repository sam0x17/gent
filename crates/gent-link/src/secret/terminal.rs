//! Read one value only from the foreground owner terminal. Keep paste frames
//! separate from keyboard commands, including when split across reads.
use super::MAX_SECRET;
use anyhow::{Result, ensure};
use rustix::termios::{self, OptionalActions, SpecialCodeIndex, Termios};
use std::{
    io::{self, IsTerminal, Write},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::{Zeroize, Zeroizing};

pub(super) fn check() -> Result<()> {
    let input = io::stdin();
    let output = io::stderr();
    ensure!(
        input.is_terminal()
            && output.is_terminal()
            && termios::ttyname(&input, Vec::new())? == termios::ttyname(&output, Vec::new())?
            && termios::tcgetpgrp(&input)? == rustix::process::getpgrp(),
        "open a foreground terminal for private entry"
    );
    Ok(())
}

struct Raw(Termios);
impl Raw {
    fn start() -> Result<Self> {
        check()?;
        let saved = termios::tcgetattr(io::stdin())?;
        let mut raw = saved.clone();
        raw.make_raw();
        raw.special_codes[SpecialCodeIndex::VMIN] = 0;
        raw.special_codes[SpecialCodeIndex::VTIME] = 2;
        termios::tcsetattr(io::stdin(), OptionalActions::Flush, &raw)?;
        let guard = Self(saved);
        ensure!(
            !termios::tcgetattr(io::stdin())?
                .local_modes
                .contains(termios::LocalModes::ECHO),
            "cannot disable terminal echo"
        );
        Ok(guard)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = io::stderr().write_all(b"\x1b[?2004l\x1b[?25h\x1b[0m\r\x1b[2K");
        let _ = termios::tcsetattr(io::stdin(), OptionalActions::Flush, &self.0);
    }
}

#[derive(PartialEq, Debug)]
enum Event {
    Wait,
    Cancel,
    Submit,
    Invalid,
}
struct Field {
    value: Zeroizing<Vec<u8>>,
    paste: bool,
    escape: usize,
    invalid: bool,
}
impl Field {
    fn new() -> Self {
        Self {
            value: Zeroizing::new(Vec::with_capacity(MAX_SECRET)),
            paste: false,
            escape: 0,
            invalid: false,
        }
    }

    fn feed(&mut self, byte: u8) -> Event {
        if self.escape > 0 {
            let sequence = if self.paste {
                b"\x1b[201~"
            } else {
                b"\x1b[200~"
            };
            if byte == sequence[self.escape] {
                self.escape += 1;
                if self.escape == sequence.len() {
                    self.paste = !self.paste;
                    self.escape = 0;
                }
                return Event::Wait;
            }
            self.escape = 0;
            self.invalid = true;
        }
        match byte {
            27 => self.escape = 1,
            3 | 4 if !self.paste => return Event::Cancel,
            21 if !self.paste => {
                self.value.zeroize();
                self.invalid = false;
            }
            8 | 127 if !self.paste => {
                if let Some(last) = self.value.last_mut() {
                    last.zeroize();
                    self.value.pop();
                }
            }
            b'\r' if !self.paste => {
                if self.invalid || self.value.iter().all(u8::is_ascii_whitespace) {
                    self.value.zeroize();
                    self.invalid = false;
                    return Event::Invalid;
                }
                return Event::Submit;
            }
            32..=126 if self.value.len() < MAX_SECRET => self.value.push(byte),
            _ => self.invalid = true,
        }
        Event::Wait
    }
}

pub(super) struct Choice<'a> {
    pub chat: &'a str,
    pub host: &'a str,
    pub purpose: &'a str,
    pub reference: &'a str,
    pub destination: Option<&'a gent_protocol::secret_handoff::Endpoint>,
}

pub(super) fn choose(choices: &[Choice<'_>], expires_at: u64) -> Result<Option<usize>> {
    let _guard = Raw::start()?;
    let mut out = io::stderr().lock();
    write!(
        out,
        "\x1b[?2004h\r\n  \x1b[1;36mGent Secrets\x1b[0m    Pending requests\r\n"
    )?;
    for (i, item) in choices.iter().enumerate() {
        write!(
            out,
            "\r\n  {:>3}  \x1b[1m{}\x1b[0m\r\n       {}  ({})  ·  {}\r\n",
            i + 1,
            item.purpose,
            crate::display::visible(item.chat),
            item.host,
            item.reference,
        )?;
        if let Some(dest) = item.destination {
            write!(
                out,
                "       Send to {} on {} ({})\r\n",
                crate::display::visible(&dest.chat_name),
                crate::display::visible(&dest.node_name),
                dest.chat_id
            )?;
        }
    }
    write!(
        out,
        "\r\n  Enter a request number, then press Enter. Esc to cancel.\r\n"
    )?;
    let mut number = 0usize;
    let mut invalid = false;
    let mut redraw = true;
    loop {
        if redraw {
            write!(out, "\r\x1b[2K  Request (1–{}) > ", choices.len())?;
            if invalid {
                write!(out, "Choose a listed request. Ctrl-U to clear")?;
            } else if number > 0 {
                write!(out, "{number}")?;
            }
            out.flush()?;
            redraw = false;
        }
        ensure!(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() < expires_at,
            "pending requests expired"
        );
        // One key at a time. Esc (including the start of a bracketed paste)
        // cancels before claiming anything. Raw drops any queued input.
        let mut key = [0];
        if rustix::io::read(io::stdin(), &mut key)? == 0 {
            check()?;
            continue;
        }
        check()?;
        match key[0] {
            3 | 4 | 27 | b'q' => return Ok(None),
            21 => {
                number = 0;
                invalid = false;
            }
            b'\r' if invalid => {
                number = 0;
                invalid = false;
            }
            _ if invalid => continue,
            b'0'..=b'9' => {
                let next = number * 10 + usize::from(key[0] - b'0');
                if next == 0 || next > choices.len() {
                    invalid = true;
                } else {
                    number = next;
                }
            }
            8 | 127 => number /= 10,
            b'\r' if number > 0 => return Ok(Some(number - 1)),
            _ => invalid = true,
        }
        redraw = true;
    }
}

pub(super) fn prompt(
    item: Choice<'_>,
    node: &str,
    expires_at: u64,
    attached: impl Fn() -> Result<()>,
    still_open: impl Fn() -> Result<bool>,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    attached()?;
    let _guard = Raw::start()?;
    let input = io::stdin();
    let mut out = io::stderr().lock();
    let label = |s: &str| {
        crate::display::visible(s)
            .chars()
            .take(36)
            .collect::<String>()
    };
    write!(
        out,
        concat!(
            "\x1b[?2004h\x1b[?25l\r\n",
            "  \x1b[1;36mGent Secrets\x1b[0m    Private terminal entry    {}\r\n\r\n",
            "  Purpose     \x1b[1m{}\x1b[0m\r\n  Chat        {}  ({})\r\n",
            "  Node        {}\r\n",
        ),
        item.reference,
        item.purpose,
        label(item.chat),
        item.host,
        label(node),
    )?;
    if let Some(dest) = item.destination {
        write!(
            out,
            "  \x1b[1;33mSend to\x1b[0m     {} on {}\r\n  Chat ID     {}\r\n  Only the destination saves a private file.\r\n",
            label(&dest.chat_name),
            label(&dest.node_name),
            dest.chat_id
        )?;
    } else {
        write!(
            out,
            "\r\n  Saves a new private file readable by this OS user.\r\n"
        )?;
    }
    write!(
        out,
        "  Enter  Encrypt and send    Esc  Cancel    Ctrl-U  Clear\r\n\r\n"
    )?;
    let mut field = Field::new();
    let mut buffer = Zeroizing::new([0u8; 1024]);
    let mut hint = "Paste or type a single-line key";
    let mut previous = "";
    let mut handled = false;
    loop {
        let display = if handled {
            "Handled elsewhere. Input discarded. Esc to close"
        } else if field.invalid {
            "Invalid input. Ctrl-U to clear"
        } else if field.value.is_empty() {
            hint
        } else {
            "••••••••••••"
        };
        if display != previous {
            write!(out, "\r\x1b[2K  Value       \x1b[36m{display}\x1b[0m")?;
            out.flush()?;
            previous = display;
        }
        ensure!(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() < expires_at,
            "secret request expired"
        );
        // Avoid an additional buffered copy in the process-wide stdin reader.
        let n = rustix::io::read(&input, &mut buffer[..])?;
        attached()?;
        // Never return to the shell automatically when another client
        // answers. The user could still be pasting into this terminal.
        if !handled && !still_open()? {
            handled = true;
            field.value.zeroize();
        }
        if n == 0 {
            if field.escape == 1 && !field.paste {
                return Ok(None);
            }
            check()?;
            continue;
        }
        ensure!(
            termios::tcgetpgrp(&input)? == rustix::process::getpgrp(),
            "terminal disconnected"
        );
        for (index, &byte) in buffer[..n].iter().enumerate() {
            match field.feed(byte) {
                Event::Wait => {}
                Event::Cancel => return Ok(None),
                Event::Submit | Event::Invalid if handled => field.value.zeroize(),
                Event::Submit if index + 1 == n => return Ok(Some(field.value)),
                Event::Submit => field.invalid = true,
                Event::Invalid => hint = "Use a nonempty printable ASCII key, up to 32 KiB",
            }
        }
        buffer.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(field: &mut Field, input: &[u8]) -> Event {
        for byte in input {
            let event = field.feed(*byte);
            if event != Event::Wait {
                return event;
            }
        }
        Event::Wait
    }
    #[test]
    fn paste_frames_and_editing() {
        let mut field = Field::new();
        assert_eq!(feed(&mut field, b"ab\x7f\x1b[20"), Event::Wait);
        assert_eq!(feed(&mut field, b"0~c\x1b[201~"), Event::Wait);
        assert_eq!(field.feed(13), Event::Submit);
        assert_eq!(&*field.value, b"ac");
        assert_eq!(feed(&mut field, b"\x15\r"), Event::Invalid);
        assert_eq!(field.feed(3), Event::Cancel);
    }
    #[test]
    fn invalid_paste_cannot_submit_a_prefix() {
        let mut field = Field::new();
        for bad in [
            b"line\rbreak".as_slice(),
            b"\x03",
            b"\0",
            b"",
            &[b'x'; MAX_SECRET + 1],
        ] {
            assert_eq!(feed(&mut field, b"\x1b[200~"), Event::Wait);
            assert_eq!(feed(&mut field, bad), Event::Wait);
            assert_eq!(feed(&mut field, b"\x1b[201~\r"), Event::Invalid);
            assert!(field.value.is_empty());
        }
        assert_eq!(feed(&mut field, &[b'x'; MAX_SECRET]), Event::Wait);
        assert_eq!(field.feed(13), Event::Submit);
    }
}
