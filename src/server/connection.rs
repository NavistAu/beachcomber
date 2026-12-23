//! One client connection: reading requests, writing answers, and dispatching each request to its op.

use super::Ctx;
use super::cache_facet::handle_layers;
use super::events::handle_events;
use super::history::handle_history;
use super::introspect::handle_introspect;
use super::put::{handle_memo, put};
use super::read::handle_get;
use super::refresh::handle_refresh;
use super::status::handle_status;
use super::watch::{WatchGuard, handle_watch};
use crate::protocol::{Request, Response};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// One client's connection: a request per line, an answer per request, until
/// the client closes it or a `watch` takes it over.
pub(super) async fn handle_connection(
    stream: tokio::net::UnixStream,
    ctx: Ctx,
) -> std::io::Result<()> {
    let peer = super::peer::peer_info_from_stream(&stream);
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let max_bytes = ctx.config.daemon().max_request_bytes();
    let mut raw = Vec::new();
    let mut out_buf = Vec::with_capacity(256);

    loop {
        raw.clear();
        let mut exceeded = false;
        loop {
            let chunk = reader.fill_buf().await?;
            if chunk.is_empty() {
                break;
            }
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if raw.len() + take > max_bytes {
                    exceeded = true;
                } else {
                    raw.extend_from_slice(&chunk[..take]);
                }
                reader.consume(take);
                break;
            }
            let len = chunk.len();
            if raw.len() + len > max_bytes {
                exceeded = true;
                reader.consume(len);
                break;
            }
            raw.extend_from_slice(chunk);
            reader.consume(len);
        }
        if exceeded {
            let resp = Response::error(format!(
                "request exceeds max_request_bytes ({max_bytes} bytes)"
            ));
            out_buf.clear();
            serde_json::to_writer(&mut out_buf, &resp).unwrap();
            out_buf.push(b'\n');
            let _ = writer.write_all(&out_buf).await;
            return Ok(());
        }
        if raw.is_empty() {
            break;
        }
        let line = match std::str::from_utf8(&raw) {
            Ok(s) => s,
            Err(e) => {
                let resp = Response::error(format!("invalid UTF-8 request: {e}"));
                out_buf.clear();
                serde_json::to_writer(&mut out_buf, &resp).unwrap();
                out_buf.push(b'\n');
                writer.write_all(&out_buf).await?;
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match serde_json::from_str::<Request>(trimmed) {
            Ok(Request::Watch { key, path }) => {
                ctx.requests_total.fetch_add(1, Ordering::Relaxed);
                // Watch takes over the connection — enter streaming mode
                let _open = WatchGuard::new(Arc::clone(&ctx.active_watches));
                handle_watch(&ctx, key, path, &mut reader, &mut writer).await;
                return Ok(());
            }
            Ok(Request::Events {
                detail,
                recent,
                since_generation,
            }) => {
                ctx.requests_total.fetch_add(1, Ordering::Relaxed);
                // Events takes over the connection — enter passive streaming mode
                handle_events(
                    &ctx,
                    libbeachcomber::EventsOptions {
                        detail,
                        recent,
                        since_generation,
                    },
                    &mut reader,
                    &mut writer,
                )
                .await;
                return Ok(());
            }
            Ok(request) => {
                ctx.requests_total.fetch_add(1, Ordering::Relaxed);
                let response = handle_request(&ctx, &request, peer.as_ref()).await;
                out_buf.clear();
                serde_json::to_writer(&mut out_buf, &response).unwrap();
                out_buf.push(b'\n');
                writer.write_all(&out_buf).await?;
            }
            Err(e) => {
                let resp = Response::error(format!("invalid request: {e}"));
                out_buf.clear();
                serde_json::to_writer(&mut out_buf, &resp).unwrap();
                out_buf.push(b'\n');
                writer.write_all(&out_buf).await?;
            }
        };
    }

    Ok(())
}

/// Answer one request: the op's handler, over the registry in force.
async fn handle_request(
    ctx: &Ctx,
    request: &Request,
    peer: Option<&libbeachcomber::acl::PeerInfo>,
) -> Response {
    // One registry for the whole request: a reload part-way through cannot
    // mix two.
    let registry = &ctx.registry.current();
    match request {
        Request::Get {
            key,
            path,
            force,
            wait,
            log,
            physical,
            fresh,
            passive,
        } => {
            handle_get(
                ctx,
                registry,
                key,
                path.as_deref(),
                *force,
                *wait,
                *log,
                *physical,
                *fresh,
                *passive,
            )
            .await
        }
        Request::Refresh { key, path } => handle_refresh(ctx, registry, key, path.as_deref()).await,
        Request::Put {
            key,
            data,
            ttl,
            path,
            persist,
            store,
        } => {
            put(
                &ctx.cache,
                registry,
                &ctx.scheduler,
                &ctx.acl,
                "cli",
                peer.cloned(),
                key,
                data,
                ttl.as_deref(),
                path.as_deref(),
                *persist,
                store.as_deref(),
            )
            .await
        }
        Request::Memo {
            key,
            path,
            hash,
            data,
            watch,
            ttl,
            log,
            persist_store,
            max_rows,
            max_age_ms,
            max_age_unlimited,
            dedupe,
            render_ms,
        } => {
            handle_memo(
                ctx,
                "cli",
                peer.cloned(),
                key,
                path.as_deref(),
                hash,
                data.as_ref(),
                watch,
                ttl.as_deref(),
                log,
                persist_store.as_deref(),
                *max_rows,
                *max_age_ms,
                *max_age_unlimited,
                *dedupe,
                *render_ms,
            )
            .await
        }
        Request::Status {} => handle_status(ctx, registry).await,
        Request::Introspect {
            subject,
            duration_secs,
        } => handle_introspect(ctx, registry, *subject, *duration_secs).await,
        Request::Layers { key, path } => handle_layers(ctx, registry, key, path.as_deref()).await,
        Request::History {
            key,
            path,
            layer,
            store,
            limit,
            since_ms,
            until_ms,
        } => {
            handle_history(
                ctx,
                registry,
                key,
                path.as_deref(),
                layer.as_deref(),
                store.as_deref(),
                *limit,
                *since_ms,
                *until_ms,
            )
            .await
        }
        Request::Hello {} => {
            let data = serde_json::json!({
                "protocol_version": crate::protocol::PROTOCOL_VERSION,
                "daemon_version": env!("BEACHCOMBER_VERSION"),
            });
            Response::ok(data, 0)
        }
        // Watch and Events are intercepted in handle_connection before reaching here
        Request::Watch { .. } => unreachable!("Watch handled before handle_request"),
        Request::Events { .. } => unreachable!("Events handled before handle_request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::Cache;
    use crate::provider::registry::ProviderRegistry;
    use crate::scheduler::{SchedulerHandle, SchedulerMessage};
    use crate::server::Server;
    use crate::watcher_registry::WatcherRegistry;
    use tokio::io::{AsyncBufReadExt, BufReader};

    /// A scheduler that has stopped draining its queue does not cost a request
    /// its connection: `get` and `watch` are answered from the cache with the
    /// queue full, one [`crate::scheduler::SCHEDULER_WAIT`] later. Parked on
    /// that send for good, each kept its descriptor after its client had gone.
    #[tokio::test(start_paused = true)]
    async fn a_request_is_answered_with_the_schedulers_queue_full() {
        use tokio::io::AsyncWriteExt;
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("sock");
        let (tx, _never_drained) = tokio::sync::mpsc::channel(1);
        let handle = SchedulerHandle::new(tx);
        handle
            .send(SchedulerMessage::Refresh {
                provider: "p".into(),
                instances: Vec::new(),
            })
            .await;
        let cache = Arc::new(Cache::new());
        let registry = ProviderRegistry::new().share(&cache);
        Server::new(
            socket.clone(),
            cache,
            registry,
            handle,
            Arc::new(WatcherRegistry::new()),
        )
        .spawn()
        .unwrap();

        for request in [
            r#"{"op":"get","key":"hostname"}"#,
            r#"{"op":"watch","key":"hostname"}"#,
        ] {
            let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
            let (reader, mut writer) = stream.into_split();
            writer
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let mut answer = String::new();
            BufReader::new(reader).read_line(&mut answer).await.unwrap();
            assert!(answer.contains(r#""ok":true"#), "{request}: {answer}");
        }
    }
}
