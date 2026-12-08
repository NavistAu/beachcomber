//! HTTP fetch boundary: the one place the daemon makes an HTTP request.

use std::time::Duration;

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

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// One request. `method` is GET, POST, PUT or PATCH; anything else is an
/// error. A non-2xx status is a response, not an error: the caller judges it.
pub fn fetch(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    #[cfg(feature = "test-hooks")]
    if let Some(dir) = std::env::var_os("COMB_HTTP_REPLAY") {
        return fixtures::replay(dir.as_ref(), method, url, headers, body.as_deref());
    }
    #[cfg(feature = "test-hooks")]
    if let Some(dir) = std::env::var_os("COMB_HTTP_RECORD") {
        let request_body = body.clone();
        let response = live(method, url, headers, body, timeout)?;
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
    live(method, url, headers, body, timeout)
}

fn live(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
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
