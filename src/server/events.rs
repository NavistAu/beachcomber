//! `events`: a passive NDJSON stream of [`DaemonEvent`] frames for UIs and
//! observers, until the client closes the connection.

use super::Ctx;
use crate::protocol::{DaemonEvent, EventKind, Response};
use crate::watcher_registry::WatcherRegistry;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::error::RecvError;
use tracing::debug;

/// Take over the connection and stream [`DaemonEvent`] frames until the client
/// closes its end (or a write fails). Strictly passive: signals no demand and
/// executes no Sources.
pub(super) async fn handle_events(
    ctx: &Ctx,
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
) {
    handle_events_io(&ctx.watchers, reader, writer).await;
}

async fn handle_events_io<R, W>(watchers: &WatcherRegistry, reader: &mut R, writer: &mut W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    // Subscribe before taking the initial generation so no event between
    // Connected and the loop can be missed.
    let mut rx = watchers.subscribe_events();
    let connected = DaemonEvent {
        generation: watchers.generation(),
        kind: EventKind::Connected,
        provider: None,
        path: None,
        at_ms: None,
        daemon_id: None,
        watermark: None,
        oldest_retained_gen: None,
        changes: None,
        summary: None,
    };
    if write_event_line(writer, &connected).await.is_err() {
        return;
    }

    let mut probe = [0u8; 1];
    loop {
        tokio::select! {
            res = rx.recv() => {
                let event = match res {
                    Ok(ev) => ev,
                    Err(RecvError::Lagged(skipped)) => {
                        debug!("events stream lagged by {skipped} event(s); emitting resync");
                        DaemonEvent {
                            generation: watchers.generation(),
                            kind: EventKind::Resync,
                            provider: None,
                            path: None,
                            at_ms: None,
                            daemon_id: None,
                            watermark: None,
                            oldest_retained_gen: None,
                            changes: None,
                            summary: None,
                        }
                    }
                    Err(RecvError::Closed) => break,
                };
                if write_event_line(writer, &event).await.is_err() {
                    break;
                }
            }
            r = reader.read(&mut probe) => {
                match r {
                    Ok(0) => debug!("events ended: client closed the connection"),
                    Ok(n) => debug!("events closed: client wrote {n} unexpected byte(s)"),
                    Err(e) => debug!("events read ended: {e}"),
                }
                break;
            }
        }
    }
}

async fn write_event_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    event: &DaemonEvent,
) -> std::io::Result<()> {
    let resp = Response::ok(serde_json::to_value(event).unwrap(), 0);
    let mut line = serde_json::to_string(&resp).unwrap();
    line.push('\n');
    writer.write_all(line.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::AsyncBufReadExt;

    #[tokio::test]
    async fn events_stream_emits_resync_on_lag_unit() {
        let watchers = Arc::new(WatcherRegistry::new());
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (server_read, mut server_write) = tokio::io::split(server_io);
        let mut server_read = BufReader::new(server_read);

        let w = Arc::clone(&watchers);
        let task = tokio::spawn(async move {
            handle_events_io(&w, &mut server_read, &mut server_write).await;
        });

        let (client_read, client_write) = tokio::io::split(client_io);
        let mut client_read = BufReader::new(client_read);

        // Wait for Connected so subscription is active.
        let mut line = String::new();
        client_read.read_line(&mut line).await.unwrap();
        let ev = libbeachcomber::EventStream::parse_line(&line).unwrap();
        assert_eq!(ev.kind, EventKind::Connected);

        // Overflow the 256-slot broadcast channel in a tight loop.
        for i in 0..300 {
            watchers.notify(&format!("p{i}"), None);
        }

        // Expect Resync (and NOT stream termination).
        let mut saw_resync = false;
        for _ in 0..310 {
            line.clear();
            let n = client_read.read_line(&mut line).await.unwrap();
            assert!(n > 0, "stream terminated instead of emitting Resync");
            let ev = libbeachcomber::EventStream::parse_line(&line).unwrap();
            if ev.kind == EventKind::Resync {
                saw_resync = true;
                break;
            }
        }
        assert!(saw_resync, "expected EventKind::Resync");

        // Closing the client end cleanly exits the handler.
        drop(client_write);
        drop(client_read);
        task.await.unwrap();
    }
}
