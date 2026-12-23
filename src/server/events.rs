//! `events`: a passive NDJSON stream of [`DaemonEvent`] frames for UIs and
//! observers, until the client closes the connection.

use super::Ctx;
use crate::protocol::{DaemonEvent, EventKind, Response};
use crate::watcher_registry::{EventReceiver, WatcherRegistry, now_ms};
use libbeachcomber::EventsOptions;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::error::RecvError;
use tracing::debug;

/// Take over the connection and stream [`DaemonEvent`] frames until the client
/// closes its end (or a write fails). Strictly passive: signals no demand and
/// executes no Sources.
pub(super) async fn handle_events(
    ctx: &Ctx,
    opts: EventsOptions,
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
) {
    handle_events_io(&ctx.watchers, opts, reader, writer).await;
}

fn compact_of(ev: &DaemonEvent) -> DaemonEvent {
    DaemonEvent {
        generation: ev.generation,
        kind: ev.kind,
        provider: ev.provider.clone(),
        path: ev.path.clone(),
        at_ms: None,
        daemon_id: None,
        watermark: None,
        oldest_retained_gen: None,
        changes: None,
        summary: None,
    }
}

async fn handle_events_io<R, W>(
    watchers: &WatcherRegistry,
    opts: EventsOptions,
    reader: &mut R,
    writer: &mut W,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let is_plain = !opts.detail && opts.recent.is_none() && opts.since_generation.is_none();
    if is_plain {
        handle_plain_events_io(watchers, reader, writer).await;
    } else {
        handle_extended_events_io(watchers, opts, reader, writer).await;
    }
}

async fn handle_plain_events_io<R, W>(watchers: &WatcherRegistry, reader: &mut R, writer: &mut W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    // Subscribe and read watermark atomically so no event between Connected
    // and the loop can be missed.
    let (watermark, mut rx) = watchers.subscribe_compact();
    let connected = DaemonEvent {
        generation: watermark,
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

async fn handle_extended_events_io<R, W>(
    watchers: &WatcherRegistry,
    opts: EventsOptions,
    reader: &mut R,
    writer: &mut W,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut sub = watchers.subscribe_and_snapshot(opts);
    let connected = DaemonEvent {
        generation: sub.watermark,
        kind: EventKind::Connected,
        provider: None,
        path: None,
        at_ms: Some(now_ms()),
        daemon_id: Some(sub.daemon_id.clone()),
        watermark: Some(sub.watermark),
        oldest_retained_gen: sub.oldest_retained_gen,
        changes: None,
        summary: None,
    };
    if write_event_line(writer, &connected).await.is_err() {
        return;
    }

    if sub.gap {
        let requested = opts.since_generation.unwrap_or(0);
        let summary = match sub.oldest_retained_gen {
            Some(oldest) => {
                format!(
                    "since_generation {requested} is outside retained range [{oldest}..={}]",
                    sub.watermark
                )
            }
            None => format!("since_generation {requested} is outside empty retained range"),
        };
        let gap_event = DaemonEvent {
            generation: sub.watermark,
            kind: EventKind::Resync,
            provider: None,
            path: None,
            at_ms: Some(now_ms()),
            daemon_id: Some(sub.daemon_id.clone()),
            watermark: Some(sub.watermark),
            oldest_retained_gen: sub.oldest_retained_gen,
            changes: None,
            summary: Some(summary),
        };
        if write_event_line(writer, &gap_event).await.is_err() {
            return;
        }
    }

    for ev in &sub.replay {
        let ok = if opts.detail {
            write_event_line(writer, ev.as_ref()).await
        } else {
            write_event_line(writer, &compact_of(ev.as_ref())).await
        };
        if ok.is_err() {
            return;
        }
    }

    let replay_done = DaemonEvent {
        generation: sub.watermark,
        kind: EventKind::ReplayDone,
        provider: None,
        path: None,
        at_ms: Some(now_ms()),
        daemon_id: Some(sub.daemon_id.clone()),
        watermark: Some(sub.watermark),
        oldest_retained_gen: sub.oldest_retained_gen,
        changes: None,
        summary: None,
    };
    if write_event_line(writer, &replay_done).await.is_err() {
        return;
    }

    let mut probe = [0u8; 1];
    loop {
        tokio::select! {
            res = recv_event(&mut sub.rx) => {
                match res {
                    Ok(ev) => {
                        let ev = ev.as_ref();
                        if ev.generation <= sub.watermark {
                            continue;
                        }
                        if write_event_line(writer, ev).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        debug!("events stream lagged by {skipped} event(s); emitting resync");
                        let resync = DaemonEvent {
                            generation: watchers.generation(),
                            kind: EventKind::Resync,
                            provider: None,
                            path: None,
                            at_ms: Some(now_ms()),
                            daemon_id: Some(sub.daemon_id.clone()),
                            watermark: None,
                            oldest_retained_gen: watchers.oldest_retained_gen(),
                            changes: None,
                            summary: Some(format!("lagged by {skipped} event(s)")),
                        };
                        if write_event_line(writer, &resync).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Closed) => break,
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

enum LiveEvent {
    Compact(DaemonEvent),
    Detail(std::sync::Arc<DaemonEvent>),
}

impl LiveEvent {
    fn as_ref(&self) -> &DaemonEvent {
        match self {
            LiveEvent::Compact(ev) => ev,
            LiveEvent::Detail(arc) => arc.as_ref(),
        }
    }
}

async fn recv_event(rx: &mut EventReceiver) -> Result<LiveEvent, RecvError> {
    match rx {
        EventReceiver::Compact(rx) => rx.recv().await.map(LiveEvent::Compact),
        EventReceiver::Detail(rx) => rx.recv().await.map(LiveEvent::Detail),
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
            handle_events_io(
                &w,
                EventsOptions::default(),
                &mut server_read,
                &mut server_write,
            )
            .await;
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
