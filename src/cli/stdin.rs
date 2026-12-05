//! Data read from stdin, bounded: a host that never closes it, or sends
//! without end, cannot hang or swell a call.

use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

/// The most stdin may carry.
pub const MAX_BYTES: usize = 1 << 20;
/// How long stdin may take to reach EOF.
pub const TIMEOUT: Duration = Duration::from_secs(1);

/// All of stdin as text, within [`MAX_BYTES`] and [`TIMEOUT`].
pub fn read() -> Result<String, String> {
    read_from(std::io::stdin(), MAX_BYTES, TIMEOUT)
}

fn read_from(
    reader: impl Read + Send + 'static,
    max: usize,
    timeout: Duration,
) -> Result<String, String> {
    let (tx, rx) = mpsc::channel();
    // The reader thread is left behind on a timeout; the process is about to exit.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = reader.take(max as u64 + 1).read_to_end(&mut bytes);
        let _ = tx.send(read.map(|_| bytes));
    });
    let bytes = match rx.recv_timeout(timeout) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => return Err(format!("could not read stdin: {e}")),
        Err(_) => {
            return Err(format!(
                "stdin did not reach EOF within {}s",
                timeout.as_secs_f64()
            ));
        }
    };
    if bytes.len() > max {
        return Err(format!("stdin is over the {max}-byte limit"));
    }
    String::from_utf8(bytes).map_err(|_| "stdin is not UTF-8".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that blocks until its sender is dropped, as an open pipe does.
    struct Held(mpsc::Receiver<()>);
    impl Read for Held {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Ok(0)
        }
    }

    #[test]
    fn reads_to_eof() {
        assert_eq!(
            read_from(&b"{\"a\":1}"[..], 16, TIMEOUT).unwrap(),
            "{\"a\":1}"
        );
    }

    #[test]
    fn exactly_the_limit_is_accepted_and_one_over_is_not() {
        assert!(read_from(&[b'x'; 8][..], 8, TIMEOUT).is_ok());
        let e = read_from(&[b'x'; 9][..], 8, TIMEOUT).unwrap_err();
        assert!(e.contains("8-byte limit"), "{e}");
    }

    #[test]
    fn a_stdin_that_never_ends_times_out() {
        let (_open, rx) = mpsc::channel();
        let e = read_from(Held(rx), 8, Duration::from_millis(50)).unwrap_err();
        assert!(e.contains("EOF within"), "{e}");
    }
}
