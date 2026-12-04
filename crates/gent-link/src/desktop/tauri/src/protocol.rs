//! One private line per supervisor operation. A stalled supervisor must never hold the UI thread.
use serde_json::Value;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    os::fd::AsFd,
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

// Bound pending operations by count. A single configuration save can span many pipe buffers.
const QUEUE_DEPTH: usize = 16;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

static OUTPUT: Mutex<Option<Output>> = Mutex::new(None);

enum Frame {
    Command(String),
    Json(Value),
}

impl Frame {
    fn deliver(self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Command(text) => out.write_all(text.as_bytes())?,
            Self::Json(value) => serde_json::to_writer(&mut *out, &value)?,
        }
        out.write_all(b"\n")?;
        out.flush()
    }
}

struct Output {
    lines: mpsc::SyncSender<Frame>,
    finished: mpsc::Receiver<io::Result<()>>,
}

impl Output {
    fn start(sink: impl Write + Send + 'static, handshake: bool) -> io::Result<Self> {
        let (lines, pending) = mpsc::sync_channel::<Frame>(QUEUE_DEPTH);
        let (done, finished) = mpsc::channel();
        let (ack, ready) = mpsc::channel();
        thread::Builder::new()
            .name("supervisor-output".into())
            .spawn(move || {
                let mut out = BufWriter::new(sink);
                if handshake {
                    let result = Frame::Command("gent-desktop-ready".into()).deliver(&mut out);
                    let failed = result.is_err();
                    if ack.send(result).is_err() || failed {
                        return;
                    }
                }
                let result = pending.iter().try_for_each(|frame| frame.deliver(&mut out));
                drop(pending);
                if let Err(error) = &result {
                    eprintln!("Gent Desktop could not write to the supervisor: {error}");
                }
                let _ = done.send(result);
            })?;
        if handshake {
            // Launch Services waits up to 30 seconds for this first line, before UI setup.
            ready.recv_timeout(Duration::from_secs(30)).map_err(|_| {
                io::Error::new(io::ErrorKind::TimedOut, "Supervisor handshake failed")
            })??;
        }
        Ok(Self { lines, finished })
    }

    fn enqueue(&self, frame: Frame) -> io::Result<()> {
        self.lines.try_send(frame).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => {
                io::Error::new(io::ErrorKind::WouldBlock, "Supervisor output queue is full")
            }
            mpsc::TrySendError::Disconnected(_) => disconnected(),
        })
    }

    fn finish(self, timeout: Duration) -> io::Result<()> {
        drop(self.lines);
        self.finished
            .recv_timeout(timeout)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Timed out draining supervisor output",
                ),
                mpsc::RecvTimeoutError::Disconnected => disconnected(),
            })?
    }
}

fn disconnected() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Supervisor disconnected")
}

pub(super) fn start(handshake: bool) -> io::Result<()> {
    // Use an unbuffered file. A blocked writer holding Rust's stdout lock would
    // also block stdout cleanup during process exit.
    let pipe = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let output = Output::start(pipe, handshake)?;
    unsafe extern "C" {
        fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
    }
    // AppKit can save the final drag from its termination notification, even
    // after Tauri's Exit event. Both supported event loops can call process::exit.
    // SAFETY: finish has static lifetime, C ABI and needs no callback context.
    if unsafe { atexit(finish) } != 0 {
        return Err(io::Error::other(
            "Cannot register supervisor output cleanup",
        ));
    }
    *OUTPUT.lock().expect("supervisor output") = Some(output);
    Ok(())
}

extern "C" fn finish() {
    let output = OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(output) = output
        && let Err(error) = output.finish(DRAIN_TIMEOUT)
    {
        let _ = writeln!(
            io::stderr(),
            "Gent Desktop could not drain supervisor output: {error}"
        );
    }
}

fn enqueue(frame: Frame) -> io::Result<()> {
    OUTPUT
        .lock()
        .expect("supervisor output")
        .as_ref()
        .ok_or_else(disconnected)?
        .enqueue(frame)
}

pub(crate) fn write(value: &Value) -> io::Result<()> {
    enqueue(Frame::Json(value.clone()))
}

pub(crate) fn send(value: Value) -> Result<(), &'static str> {
    let result = match value {
        Value::String(line_value)
            if matches!(
                line_value.as_str(),
                "refresh" | "start" | "stop" | "restart"
            ) =>
        {
            enqueue(Frame::Command(line_value))
        }
        Value::Object(_)
            if value["op"].as_str().is_some_and(|op| {
                !op.starts_with("notification_")
                    && !matches!(op, "save_tray_size" | "save_tray_dock")
            }) =>
        {
            enqueue(Frame::Json(value))
        }
        _ => return Err("Unknown supervisor operation"),
    };
    result.map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => "Supervisor output queue is full",
        _ => "Supervisor disconnected",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{io::Read, process::Command};

    #[test]
    fn stalled_pipe_rejects_excess_work_and_bounds_shutdown() {
        let (mut reader, pipe) = io::pipe().unwrap();
        let output = Output::start(pipe, false).unwrap();
        // Larger than the default pipe capacity on both supported platforms.
        let first = "x".repeat(4 * 1024 * 1024);
        let size = first.len();
        let (done, submitted) = mpsc::channel();
        let (go, writing) = mpsc::channel();
        thread::spawn(move || {
            output.enqueue(Frame::Command(first)).unwrap();
            writing.recv().unwrap();
            for index in 0..QUEUE_DEPTH {
                output.enqueue(Frame::Command(index.to_string())).unwrap();
            }
            let overflow = output
                .enqueue(Frame::Command("rejected".into()))
                .unwrap_err();
            let shutdown = output.finish(Duration::from_millis(50)).unwrap_err();
            done.send((overflow.kind(), shutdown.kind())).unwrap();
        });

        // Reading one byte proves the worker has taken the first frame. Keep
        // the reader open and stalled until submission and shutdown both return.
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"x");
        go.send(()).unwrap();
        assert_eq!(
            submitted.recv_timeout(Duration::from_secs(3)).unwrap(),
            (io::ErrorKind::WouldBlock, io::ErrorKind::TimedOut)
        );
        let mut remainder = Vec::new();
        reader.read_to_end(&mut remainder).unwrap();
        let (body, queued) = remainder.split_at(size - 1);
        assert!(body.iter().all(|&byte| byte == b'x'));
        let expected = (0..QUEUE_DEPTH)
            .map(|n| format!("{n}\n"))
            .collect::<String>();
        assert_eq!(queued, format!("\n{expected}").as_bytes());
    }

    #[test]
    fn handshake_large_config_and_final_layout_are_delivered_in_order() {
        const CHILD: &str = "GENT_TEST_PRESENTER_EXIT";
        let config = json!({"op":"save","text":"\"\\\n".repeat(400_000),"publish":false});
        let layout = json!({"op":"save_tray_size","display":"test","width":480,"height":600});
        let node = "06732cbe-389f-42eb-932f-85abf8963210";
        let review = "018f03cc-7f18-7000-8000-000000000001";
        let moves = [
            json!({"op":"manage","action":{"kind":"preview_web_move","id":node,"at_revision":12}}),
            json!({"op":"manage","action":{"kind":"move_web","review_id":review,"destination":node}}),
        ];
        if std::env::var_os(CHILD).is_some() {
            start(true).unwrap();
            send(json!("refresh")).unwrap();
            send(config).unwrap();
            for action in moves {
                send(action).unwrap();
            }
            write(&layout).unwrap();
            // Tauri's event loop can exit the process without returning to main.
            std::process::exit(0);
        }

        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "protocol::tests::handshake_large_config_and_final_layout_are_delivered_in_order",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success());
        let stdout = String::from_utf8(child.stdout).unwrap();
        let (_, output) = stdout.split_once("gent-desktop-ready\n").unwrap();
        let mut lines = output.split_terminator('\n');
        assert_eq!(lines.next(), Some("refresh"));
        let save = lines.next().unwrap();
        assert!(save.len() > 1024 * 1024);
        assert_eq!(serde_json::from_str::<Value>(save).unwrap(), config);
        for action in moves {
            assert_eq!(
                serde_json::from_str::<Value>(lines.next().unwrap()).unwrap(),
                action
            );
        }
        assert_eq!(
            serde_json::from_str::<Value>(lines.next().unwrap()).unwrap(),
            layout
        );
        assert!(lines.next().is_none());
        assert!(output.ends_with('\n'));
    }
}
