//! A private headless X server for the self-test's children: `Xvfb` on the
//! first free display number, which it reports itself (`-displayfd`), killed
//! when dropped. The children draw there with GTK's X11 backend.

use std::io::{BufRead as _, BufReader, ErrorKind, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::Context as _;

/// The screen the server offers: room for any window at scale 2.
const SCREEN: &str = "3840x2400x24";

/// Longest Xvfb may take to report its display number.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// A running Xvfb.
#[derive(Debug)]
pub struct Display {
    server: Child,
    name: String,
}

impl Display {
    /// [`Display::launch`] for tests that skip without a server: `None`
    /// when Xvfb is not on `PATH` or does not come up.
    #[cfg(test)]
    pub fn start() -> Option<Self> {
        Self::launch().ok().flatten()
    }

    /// Start Xvfb; `None` when it is not on `PATH`.
    ///
    /// # Errors
    ///
    /// When Xvfb is there but cannot be started, or reports no display
    /// within [`START_TIMEOUT`]; it is killed then.
    pub fn launch() -> anyhow::Result<Option<Self>> {
        let spawned = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                SCREEN,
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut server = match spawned {
            Ok(server) => server,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("cannot start Xvfb"),
        };
        let number = server
            .stdout
            .take()
            .context("stdout is piped")
            .and_then(|stdout| display_number(stdout, START_TIMEOUT));
        match number {
            Ok(number) => Ok(Some(Self {
                name: format!(":{number}"),
                server,
            })),
            Err(error) => {
                let _ = server.kill();
                let _ = server.wait();
                Err(error)
            }
        }
    }

    /// The `DISPLAY` value.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// The display number Xvfb writes as the first line of `output`, read on a
/// thread of its own since a blocking read has no deadline; killing the
/// server ends a read that is still waiting.
///
/// # Errors
///
/// When no line comes within `timeout`, or it is not a number.
fn display_number(output: impl Read + Send + 'static, timeout: Duration) -> anyhow::Result<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let read = BufReader::new(output).read_line(&mut line).map(|_| line);
        let _ = sender.send(read);
    });
    let line = receiver
        .recv_timeout(timeout)
        .context("Xvfb reported no display in time")?
        .context("cannot read Xvfb's display number")?;
    let number = line.trim();
    anyhow::ensure!(
        !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()),
        "Xvfb reported no display number: {number:?}"
    );
    Ok(number.to_owned())
}

impl Drop for Display {
    fn drop(&mut self) {
        // Already gone is fine; a leaked server is what this prevents.
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Output that stays silent until the sender is dropped.
    struct Silent(mpsc::Receiver<()>);

    impl Read for Silent {
        /// Wait for the sender to go, then report the end; the buffer is
        /// left alone.
        fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Ok(0)
        }
    }

    #[test]
    fn a_server_that_reports_nothing_times_out() {
        let (_open, silent) = mpsc::channel();
        assert!(display_number(Silent(silent), Duration::from_millis(20)).is_err());
        let number = display_number(&b"99\n"[..], Duration::from_secs(5));
        assert_eq!(number.expect("a number"), "99");
        assert!(display_number(&b""[..], Duration::from_secs(5)).is_err());
    }
}
