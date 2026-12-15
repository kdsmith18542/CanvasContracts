use std::path::Path;

use crate::error::{CanvasError, CanvasResult};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArchiveSubmitResult {
    pub storage_pointer: String,
    pub content_hash: String,
    pub checkpoint_id: Option<String>,
}

/// Submits an artifact bundle to `{chrononode_url}/v1/artifacts`.
///
/// Reads `CHRONONODE_API_KEY` from the environment and sends it as the
/// `X-API-Key` header when set (ChronoNode protects mutating endpoints with
/// this key).
pub fn submit_artifact_bundle(
    bundle_path: &Path,
    chrononode_url: &str,
) -> CanvasResult<ArchiveSubmitResult> {
    let api_key = std::env::var("CHRONONODE_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty());
    submit_artifact_bundle_with_api_key(bundle_path, chrononode_url, api_key.as_deref())
}

/// Like [`submit_artifact_bundle`], with an explicit API key instead of reading
/// `CHRONONODE_API_KEY`.
pub fn submit_artifact_bundle_with_api_key(
    bundle_path: &Path,
    chrononode_url: &str,
    api_key: Option<&str>,
) -> CanvasResult<ArchiveSubmitResult> {
    let bytes = std::fs::read(bundle_path).map_err(CanvasError::Io)?;
    let client = crate::tls::blocking_client();
    let url = format!("{}/v1/artifacts", chrononode_url.trim_end_matches('/'));

    let mut request = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream");
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        request = request.header("X-API-Key", key);
    }
    let response = request
        .body(bytes)
        .send()
        .map_err(|e| CanvasError::Network(format!("ChronoNode archive submit failed: {}", e)))?;

    if !response.status().is_success() {
        return Err(CanvasError::Network(format!(
            "ChronoNode archive submit returned status {}",
            response.status()
        )));
    }

    let body: serde_json::Value = response
        .json()
        .map_err(|e| CanvasError::Network(format!("ChronoNode response parse failed: {}", e)))?;

    let storage_pointer = body
        .get("storage_pointer")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            CanvasError::Validation("ChronoNode response missing storage_pointer".to_string())
        })?
        .to_string();

    let content_hash = body
        .get("content_hash")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            CanvasError::Validation("ChronoNode response missing content_hash".to_string())
        })?
        .to_string();

    validate_content_hash_format(&content_hash)?;

    Ok(ArchiveSubmitResult {
        storage_pointer,
        content_hash,
        checkpoint_id: body
            .get("checkpoint_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    })
}

/// Resolve the ChronoNode base URL for `archive submit`.
///
/// Precedence: the explicit CLI flag, `CANVAS_CHRONONODE_URL`, then the
/// configured `chrononode.api_url`. Unlike the read-only ChronoNode client,
/// archive submit does not fall back to `baals.node_url`; an error is returned
/// when no URL is configured.
pub fn resolve_archive_chrononode_url(
    cli_url: Option<&str>,
    config_url: Option<&str>,
    env_url: Option<&str>,
) -> CanvasResult<String> {
    let candidates = [cli_url, env_url, config_url];
    let url = candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|url| !url.is_empty())
        .ok_or_else(|| {
            CanvasError::Config(
                "No ChronoNode URL configured: pass --chrononode-url, set CANVAS_CHRONONODE_URL, or set chrononode.api_url"
                    .to_string(),
            )
        })?;
    if url.eq_ignore_ascii_case("mock") {
        return Err(CanvasError::Config(
            "ChronoNode URL \"mock\" is only supported by the ChronoNode client; archive submit requires a real endpoint"
                .to_string(),
        ));
    }
    Ok(url.to_string())
}

/// Downloads an archived artifact from
/// `{chrononode_url}/v1/artifacts/{content_hash}/bytes` and checks that the
/// bytes hash to `content_hash`.
///
/// The hash is the artifact's address, so the download is checked against
/// the hash the caller asked for, never against anything the server reports.
/// At most `max_bytes` are read; a larger body is refused.
pub fn fetch_artifact_bytes(
    chrononode_url: &str,
    content_hash: &str,
    max_bytes: u64,
) -> CanvasResult<Vec<u8>> {
    use std::io::Read;

    validate_content_hash_format(content_hash)?;
    let url = format!(
        "{}/v1/artifacts/{}/bytes",
        chrononode_url.trim_end_matches('/'),
        content_hash.replace(':', "%3A")
    );
    let response = crate::tls::blocking_client()
        .get(&url)
        .send()
        .map_err(|e| CanvasError::Network(format!("ChronoNode archive download failed: {}", e)))?;
    if !response.status().is_success() {
        return Err(CanvasError::Network(format!(
            "ChronoNode archive download returned status {}",
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes)
    {
        return Err(CanvasError::Validation(format!(
            "Archived artifact is larger than {max_bytes} bytes"
        )));
    }
    let mut bytes = Vec::new();
    response
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CanvasError::Network(format!("ChronoNode archive download failed: {}", e)))?;
    if bytes.len() as u64 > max_bytes {
        return Err(CanvasError::Validation(format!(
            "Archived artifact is larger than {max_bytes} bytes"
        )));
    }
    let actual = crate::artifact::hash::hash_bytes_prefixed(&bytes);
    if !actual.eq_ignore_ascii_case(content_hash) {
        return Err(CanvasError::Validation(format!(
            "Downloaded artifact hash mismatch: requested={content_hash}, actual={actual}"
        )));
    }
    Ok(bytes)
}

pub fn validate_content_hash_format(content_hash: &str) -> CanvasResult<()> {
    if !content_hash.starts_with("sha256:") {
        return Err(CanvasError::Validation(format!(
            "Invalid content hash format '{}': expected sha256:<hex>",
            content_hash
        )));
    }
    let hex_part = &content_hash[7..];
    if hex_part.len() != 64 || !hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(CanvasError::Validation(format!(
            "Invalid content hash hex '{}': expected 64 hex chars",
            hex_part
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serves one HTTP response and returns the raw request headers.
    fn one_shot_server(response_body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..n]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    // Assume small body fits in already-received bytes; drain content-length.
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    let headers_end = text.find("\r\n\r\n").map(|i| i + 4).unwrap_or(text.len());
                    let content_length = text[..headers_end]
                        .lines()
                        .find_map(|line| {
                            let lower = line.to_ascii_lowercase();
                            lower
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    while buffer.len() < headers_end + content_length {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                    }
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&buffer).to_string()
        });
        (format!("http://{}", addr), handle)
    }

    #[test]
    fn fetch_artifact_bytes_checks_hash_and_size() {
        const BODY: &str = "archived-bundle-bytes";
        let good = crate::artifact::hash::hash_bytes_prefixed(BODY.as_bytes());

        let (url, handle) = one_shot_server(BODY);
        let bytes = fetch_artifact_bytes(&url, &good, 1024).unwrap();
        assert_eq!(bytes, BODY.as_bytes());
        let request = handle.join().unwrap();
        assert!(
            request.starts_with(&format!(
                "GET /v1/artifacts/{}/bytes",
                good.replace(':', "%3A")
            )),
            "{request}"
        );

        let wrong = format!("sha256:{}", "0".repeat(64));
        let (url, handle) = one_shot_server(BODY);
        let error = fetch_artifact_bytes(&url, &wrong, 1024).unwrap_err();
        handle.join().unwrap();
        assert!(error.to_string().contains("hash mismatch"), "{error}");

        let (url, handle) = one_shot_server(BODY);
        let error = fetch_artifact_bytes(&url, &good, 4).unwrap_err();
        handle.join().unwrap();
        assert!(error.to_string().contains("larger than"), "{error}");
    }

    const SUBMIT_RESPONSE: &str = r#"{"storage_pointer":"local_fs:test-bundle","content_hash":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","checkpoint_id":"cp-1"}"#;

    #[test]
    fn archive_submit_sends_api_key_when_given() {
        let (url, handle) = one_shot_server(SUBMIT_RESPONSE);
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b"bundle-bytes").unwrap();

        let result =
            submit_artifact_bundle_with_api_key(tmp.path(), &url, Some("secret-key")).unwrap();
        assert_eq!(result.storage_pointer, "local_fs:test-bundle");
        assert_eq!(result.checkpoint_id.as_deref(), Some("cp-1"));

        let request = handle.join().unwrap();
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains("x-api-key: secret-key"),
            "expected X-API-Key header in request:\n{}",
            request
        );
    }

    #[test]
    fn archive_submit_omits_api_key_when_not_given() {
        let (url, handle) = one_shot_server(SUBMIT_RESPONSE);
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b"bundle-bytes").unwrap();

        submit_artifact_bundle_with_api_key(tmp.path(), &url, None).unwrap();
        let request = handle.join().unwrap();
        assert!(!request.to_ascii_lowercase().contains("x-api-key:"));
    }

    #[test]
    fn archive_chrononode_url_resolution_prefers_cli_then_env_then_config() {
        assert_eq!(
            resolve_archive_chrononode_url(
                Some(" https://cli.resurge.cc "),
                Some("https://config.resurge.cc"),
                Some("https://env.resurge.cc"),
            )
            .unwrap(),
            "https://cli.resurge.cc"
        );
        assert_eq!(
            resolve_archive_chrononode_url(
                None,
                Some("https://config.resurge.cc"),
                Some(" https://env.resurge.cc "),
            )
            .unwrap(),
            "https://env.resurge.cc"
        );
        assert_eq!(
            resolve_archive_chrononode_url(None, Some("https://config.resurge.cc"), None).unwrap(),
            "https://config.resurge.cc"
        );
        // Blank values are ignored rather than shadowing a lower-precedence source.
        assert_eq!(
            resolve_archive_chrononode_url(
                Some("  "),
                Some("https://config.resurge.cc"),
                Some(""),
            )
            .unwrap(),
            "https://config.resurge.cc"
        );

        let missing = resolve_archive_chrononode_url(None, None, None).unwrap_err();
        assert!(missing.to_string().contains("No ChronoNode URL configured"));
        assert!(resolve_archive_chrononode_url(None, None, Some("mock"))
            .unwrap_err()
            .to_string()
            .contains("only supported by the ChronoNode client"));
    }

    #[test]
    fn valid_hash_format_passes() {
        validate_content_hash_format(
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap();
    }

    #[test]
    fn invalid_hash_format_fails() {
        assert!(validate_content_hash_format("abc").is_err());
        assert!(validate_content_hash_format("sha256:xyz").is_err());
    }
}
