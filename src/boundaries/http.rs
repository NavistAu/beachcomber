//! HTTP fetch boundary: the one place the daemon makes an HTTP request.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Default upper bound on an HTTP response body (10 MiB).
pub const DEFAULT_MAX_HTTP_BYTES: u64 = 10 * 1024 * 1024;

static MAX_HTTP_BYTES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(DEFAULT_MAX_HTTP_BYTES);

pub fn set_max_http_bytes(bytes: u64) {
    MAX_HTTP_BYTES.store(bytes.max(1024), std::sync::atomic::Ordering::Relaxed);
}

pub fn max_http_bytes() -> u64 {
    MAX_HTTP_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Per-host pacing for outbound `_.url()` requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HttpPacing {
    /// Minimum spacing between requests to the same host.
    pub min_interval: Duration,
    /// Maximum random jitter added to each scheduled slot (`0..=max_jitter`).
    pub max_jitter: Duration,
}

impl HttpPacing {
    pub const ZERO: Self = Self {
        min_interval: Duration::ZERO,
        max_jitter: Duration::ZERO,
    };

    pub fn is_active(self) -> bool {
        !self.min_interval.is_zero() || !self.max_jitter.is_zero()
    }
}

static DEFAULT_PACING: Mutex<HttpPacing> = Mutex::new(HttpPacing::ZERO);

/// Set the process-wide default HTTP pacing (from `[daemon.http]`).
pub fn set_default_pacing(pacing: HttpPacing) {
    *DEFAULT_PACING.lock().unwrap_or_else(|e| e.into_inner()) = pacing;
}

/// Read the process-wide default HTTP pacing.
pub fn default_pacing() -> HttpPacing {
    *DEFAULT_PACING.lock().unwrap_or_else(|e| e.into_inner())
}

static HOST_SLOTS: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

/// Parse a rate string into a minimum interval between requests.
///
/// Accepts:
/// - `"N/s"`, `"N/m"`, `"N/h"` (positive finite float `N`, e.g. `"2/s"` -> 500ms,
///   `"30/m"` -> 2s, `"0.5/s"` -> 2s)
/// - or any duration in the standard grammar via `libbeachcomber::duration::parse`
///   (e.g. `"250ms"`, `"1s"`, `"0s"`).
pub fn parse_rate(s: &str) -> Result<Duration, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(
            "invalid rate ``: expected N/s, N/m, N/h or a duration (e.g. \"2/s\", \"30/m\", \"250ms\")"
                .into(),
        );
    }
    if let Some((num_str, unit_str)) = trimmed.split_once('/') {
        let period_secs = match unit_str.trim() {
            "s" => 1.0_f64,
            "m" => 60.0_f64,
            "h" => 3600.0_f64,
            _ => {
                return Err(format!(
                    "invalid rate `{trimmed}`: unit must be /s, /m or /h"
                ));
            }
        };
        let n: f64 = num_str.trim().parse().map_err(|_| {
            format!("invalid rate `{trimmed}`: expected a positive number before /{unit_str}")
        })?;
        if !n.is_finite() || n <= 0.0 {
            return Err(format!(
                "invalid rate `{trimmed}`: rate must be a finite number greater than 0"
            ));
        }
        let interval_secs = period_secs / n;
        if !interval_secs.is_finite() {
            return Err(format!("invalid rate `{trimmed}`: interval overflows"));
        }
        return Duration::try_from_secs_f64(interval_secs)
            .map_err(|_| format!("invalid rate `{trimmed}`: interval overflows"));
    }
    libbeachcomber::duration::parse(trimmed).ok_or_else(|| {
        format!(
            "invalid rate `{trimmed}`: expected N/s, N/m, N/h or a duration (e.g. \"2/s\", \"30/m\", \"250ms\")"
        )
    })
}

/// Extract the lowercased `host[:port]` key used for per-host pacing.
pub(crate) fn host_key(url: &str) -> Option<String> {
    let uri = ureq::http::Uri::try_from(url).ok()?;
    let host = uri.host()?.to_ascii_lowercase();
    match uri.port_u16() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host),
    }
}

/// Pure slot calculation: advances `slots[host]` to `max(now, prev + min_interval) + jitter`
/// and returns how long the caller must wait from `now` (`Duration::ZERO` if immediate).
pub(crate) fn schedule_slot(
    slots: &mut HashMap<String, Instant>,
    host: &str,
    now: Instant,
    min_interval: Duration,
    jitter: Duration,
) -> Duration {
    let base = match slots.get(host).copied() {
        Some(prev) => prev.checked_add(min_interval).unwrap_or(now).max(now),
        None => now,
    };
    let slot = base.checked_add(jitter).unwrap_or(base);
    slots.insert(host.to_string(), slot);
    slot.saturating_duration_since(now)
}

/// Uniformly sample a jitter duration in `0..=max_jitter` using std `RandomState`.
fn random_jitter(max_jitter: Duration) -> Duration {
    let max_nanos = max_jitter.as_nanos();
    if max_nanos == 0 {
        return Duration::ZERO;
    }
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(0);
    let r = hasher.finish() as u128;
    let span = max_nanos.saturating_add(1);
    let nanos = r % span;
    Duration::from_nanos(nanos.min(u64::MAX as u128) as u64)
}

fn pace_host(url: &str, pacing: HttpPacing) {
    if !pacing.is_active() {
        return;
    }
    let Some(host) = host_key(url) else {
        return;
    };
    let jitter = random_jitter(pacing.max_jitter);
    let wait = {
        let mut slots = HOST_SLOTS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        schedule_slot(
            &mut slots,
            &host,
            Instant::now(),
            pacing.min_interval,
            jitter,
        )
    };
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// One request using the process-wide default pacing. `method` is GET, POST,
/// PUT or PATCH; anything else is an error. A non-2xx status is a response,
/// not an error: the caller judges it.
pub fn fetch(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    fetch_paced(method, url, headers, body, timeout, None)
}

/// One request with optional per-call [`HttpPacing`] (falling back to
/// [`default_pacing()`] when `None`).
pub fn fetch_paced(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    pacing: Option<HttpPacing>,
) -> Result<HttpResponse, String> {
    #[cfg(feature = "test-hooks")]
    if let Some(dir) = std::env::var_os("COMB_HTTP_REPLAY") {
        return fixtures::replay(dir.as_ref(), method, url, headers, body.as_deref());
    }
    let effective = pacing.unwrap_or_else(default_pacing);
    #[cfg(feature = "test-hooks")]
    if let Some(dir) = std::env::var_os("COMB_HTTP_RECORD") {
        let request_body = body.clone();
        let response = live(method, url, headers, body, timeout, effective)?;
        fixtures::record(
            dir.as_ref(),
            method,
            url,
            headers,
            request_body.as_deref(),
            &response,
        )?;
        return Ok(response);
    }
    live(method, url, headers, body, timeout, effective)
}

fn live(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    pacing: HttpPacing,
) -> Result<HttpResponse, String> {
    pace_host(url, pacing);
    let config = ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    let response = match method {
        "GET" => {
            let mut req = agent.get(url);
            for (key, val) in headers {
                req = req.header(key.as_str(), val.as_str());
            }
            req.call()
        }
        "POST" | "PUT" | "PATCH" => {
            let mut req = match method {
                "PUT" => agent.put(url),
                "PATCH" => agent.patch(url),
                _ => agent.post(url),
            };
            for (key, val) in headers {
                req = req.header(key.as_str(), val.as_str());
            }
            let body_bytes = body.unwrap_or_default();
            req.send(body_bytes.as_slice())
        }
        other => {
            return Err(format!(
                "unsupported method {other}: expected GET, POST, PUT or PATCH"
            ));
        }
    };

    let mut response = match response {
        Ok(resp) => resp,
        Err(e) => return Err(e.to_string()),
    };

    let status = response.status().as_u16();

    let body_bytes = response
        .body_mut()
        .with_config()
        .limit(max_http_bytes())
        .read_to_vec()
        .map_err(|e| e.to_string())?;

    Ok(HttpResponse {
        status,
        body: body_bytes,
    })
}

/// Recorded responses for the recipe tests (`test-hooks`): `COMB_HTTP_REPLAY`
/// answers from a directory of fixtures, `COMB_HTTP_RECORD` writes them.
///
/// A fixture is one JSON file: `method`, `url` (query included), `headers`
/// (the request's header names, never their values), `request_body` (text or
/// null), and the response's `status` and `body` (a JSON string is the body's
/// raw text; any other JSON value is the body, serialized).
#[cfg(feature = "test-hooks")]
mod fixtures {
    use super::HttpResponse;
    use serde_json::{Value, json};
    use std::path::Path;

    /// The request's identity: method, URL, sorted lowercased header names
    /// and the body's sha256, hashed.
    fn key(method: &str, url: &str, names: &[String], body: Option<&[u8]>) -> String {
        let mut names: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
        names.sort();
        let body = sha256_hex(body.unwrap_or_default());
        let line = format!("{method}\n{url}\n{}\n{body}", names.join(","));
        sha256_hex(line.as_bytes())
    }

    fn sha256_hex(b: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    fn names(headers: &[(String, String)]) -> Vec<String> {
        headers.iter().map(|(k, _)| k.clone()).collect()
    }

    fn fixture_key(f: &Value) -> Option<String> {
        let names: Vec<String> = f["headers"]
            .as_array()?
            .iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect();
        Some(key(
            f["method"].as_str()?,
            f["url"].as_str()?,
            &names,
            f["request_body"].as_str().map(str::as_bytes),
        ))
    }

    pub(super) fn replay(
        dir: &Path,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, String> {
        let wanted = key(method, url, &names(headers), body);
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(f) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if fixture_key(&f).as_deref() != Some(wanted.as_str()) {
                continue;
            }
            let body = match &f["body"] {
                Value::String(s) => s.clone().into_bytes(),
                other => serde_json::to_vec(other).unwrap_or_default(),
            };
            return Ok(HttpResponse {
                status: f["status"].as_u64().unwrap_or(200) as u16,
                body,
            });
        }
        let shown = url.split('?').next().unwrap_or(url);
        Err(format!(
            "no recorded response for {method} {shown} (key {wanted})"
        ))
    }

    pub(super) fn record(
        dir: &Path,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        request_body: Option<&[u8]>,
        response: &HttpResponse,
    ) -> Result<(), String> {
        let wanted = key(method, url, &names(headers), request_body);
        let text = String::from_utf8_lossy(&response.body).into_owned();
        let body = match serde_json::from_str::<Value>(&text) {
            Ok(Value::String(_)) | Err(_) => Value::String(text),
            Ok(v) => v,
        };
        let mut names = names(headers);
        names.sort();
        let fixture = json!({
            "method": method,
            "url": url,
            "headers": names,
            "request_body": request_body.map(|b| String::from_utf8_lossy(b).into_owned()),
            "status": response.status,
            "body": body,
        });
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let pretty = serde_json::to_string_pretty(&fixture).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{}.json", &wanted[..16])), pretty + "\n")
            .map_err(|e| e.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn hdr(names: &[&str]) -> Vec<(String, String)> {
            names
                .iter()
                .map(|n| (n.to_string(), "secret-value".to_string()))
                .collect()
        }

        fn recorded(dir: &Path) {
            let response = HttpResponse {
                status: 200,
                body: br#"{"ok":1}"#.to_vec(),
            };
            record(
                dir,
                "POST",
                "https://example.test/q?a=1",
                &hdr(&["Content-Type", "authorization"]),
                Some(b"{}"),
                &response,
            )
            .unwrap();
        }

        #[test]
        fn http_replay_answers_a_recorded_request() {
            let dir = tempfile::tempdir().unwrap();
            recorded(dir.path());
            let got = replay(
                dir.path(),
                "POST",
                "https://example.test/q?a=1",
                &hdr(&["authorization", "content-type"]),
                Some(b"{}"),
            )
            .unwrap();
            assert_eq!(got.status, 200);
            assert_eq!(got.body, br#"{"ok":1}"#);
            let written = std::fs::read_dir(dir.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap();
            let text = std::fs::read_to_string(written.path()).unwrap();
            assert!(!text.contains("secret-value"), "{text}");
        }

        #[test]
        fn http_replay_misses_a_dropped_header_or_changed_body() {
            let dir = tempfile::tempdir().unwrap();
            recorded(dir.path());
            let url = "https://example.test/q?a=1";
            let err = replay(
                dir.path(),
                "POST",
                url,
                &hdr(&["content-type"]),
                Some(b"{}"),
            )
            .unwrap_err();
            assert!(err.contains("POST https://example.test/q (key "), "{err}");
            assert!(!err.contains("a=1"), "{err}");
            assert!(
                replay(
                    dir.path(),
                    "POST",
                    url,
                    &hdr(&["authorization", "content-type"]),
                    Some(b"[]"),
                )
                .is_err()
            );
        }

        #[test]
        fn http_replay_reads_a_string_body_as_text() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("a.json"),
                r#"{"method":"GET","url":"https://x.test/","headers":[],"request_body":null,"status":401,"body":"nope"}"#,
            )
            .unwrap();
            let got = replay(dir.path(), "GET", "https://x.test/", &[], None).unwrap();
            assert_eq!((got.status, got.body), (401, b"nope".to_vec()));
        }
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    #[test]
    fn http_host_key_extracts_lowercased_host_and_optional_port() {
        assert_eq!(
            host_key("https://API.GitHub.COM/repos/a/b?q=1").as_deref(),
            Some("api.github.com")
        );
        assert_eq!(
            host_key("http://LocalHost:8080/v1/query").as_deref(),
            Some("localhost:8080")
        );
        assert_eq!(
            host_key("https://Example.Test:8443/path").as_deref(),
            Some("example.test:8443")
        );
        assert_eq!(
            host_key("http://[::1]:9000/status").as_deref(),
            Some("[::1]:9000")
        );
        assert_eq!(host_key("not a url"), None);
    }

    #[test]
    fn http_parse_rate_supports_rates_and_durations() {
        assert_eq!(parse_rate("2/s").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_rate("30/m").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_rate("0.5/s").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_rate("60/h").unwrap(), Duration::from_secs(60));
        assert_eq!(parse_rate(" 4 / s ").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_rate("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_rate("1s").unwrap(), Duration::from_secs(1));
        assert_eq!(parse_rate("0s").unwrap(), Duration::ZERO);
    }

    #[test]
    fn http_parse_rate_rejects_invalid_inputs() {
        for bad in [
            "",
            "0/s",
            "-2/s",
            "NaN/s",
            "inf/s",
            "-inf/m",
            "2/d",
            "2/ms",
            "abc/s",
            "not-a-rate",
            "1e-309/h",
        ] {
            assert!(
                parse_rate(bad).is_err(),
                "expected parse_rate({bad:?}) to fail"
            );
        }
    }

    #[test]
    fn http_schedule_slot_paces_same_host_and_isolates_other_hosts() {
        let mut slots = HashMap::new();
        let t0 = Instant::now();
        let interval = Duration::from_millis(500);
        let jitter = Duration::from_millis(100);

        // First call to host A: starts at now + jitter.
        assert_eq!(
            schedule_slot(&mut slots, "a.test", t0, interval, jitter),
            jitter
        );

        // Immediate second call to host A at t0: prev was t0+100ms, so next is t0+600ms+50ms = 650ms wait.
        let wait2 = schedule_slot(
            &mut slots,
            "a.test",
            t0,
            interval,
            Duration::from_millis(50),
        );
        assert_eq!(wait2, Duration::from_millis(650));

        // Call to a different host B at t0 is completely independent (no wait with zero jitter).
        let wait_b = schedule_slot(&mut slots, "b.test", t0, interval, Duration::ZERO);
        assert_eq!(wait_b, Duration::ZERO);

        // Later call to host A well after prev + min_interval: starts at now, no extra wait.
        let t_later = t0 + Duration::from_secs(5);
        let wait3 = schedule_slot(&mut slots, "a.test", t_later, interval, Duration::ZERO);
        assert_eq!(wait3, Duration::ZERO);
    }

    #[test]
    fn http_random_jitter_stays_within_bounds() {
        assert_eq!(random_jitter(Duration::ZERO), Duration::ZERO);
        let max = Duration::from_millis(100);
        for _ in 0..64 {
            assert!(random_jitter(max) <= max);
        }
    }
}
