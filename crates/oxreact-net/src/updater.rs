// SPDX-License-Identifier: MIT
//! HTTPS-only bounded streaming downloader for the application updater.
//!
//! This transport is deliberately independent of `network.allow`: the updater
//! endpoint is fixed in the signed pack (not chosen by page JavaScript), and
//! release hosts such as GitHub Releases redirect downloads to CDN origins.

use std::{fmt, time::Duration};

use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use tokio::time::{Instant, timeout};
use url::Url;

/// Maximum redirect hops followed for one updater request.
pub const MAX_REDIRECTS: usize = 10;

/// Default stall timeout waiting for the next HTTP response or body chunk.
pub const DEFAULT_CHUNK_TIMEOUT: Duration = Duration::from_secs(30);

/// Default total wall-clock timeout for one updater download.
pub const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(600);

/// Options controlling an updater HTTP GET download.
#[derive(Clone, Debug)]
pub struct DownloadOptions {
    /// Optional custom request headers (sent only to the initial origin;
    /// stripped on any cross-origin redirect).
    pub headers: Vec<(String, String)>,
    /// Hard upper bound on response body bytes.
    pub max_bytes: u64,
    /// Maximum wait for response headers or each individual body chunk.
    pub chunk_timeout: Duration,
    /// Maximum total duration for the entire request and body stream.
    pub total_timeout: Duration,
    /// Maximum redirect hops allowed.
    pub max_redirects: usize,
}

impl DownloadOptions {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            headers: Vec::new(),
            max_bytes,
            chunk_timeout: DEFAULT_CHUNK_TIMEOUT,
            total_timeout: DEFAULT_TOTAL_TIMEOUT,
            max_redirects: MAX_REDIRECTS,
        }
    }
}

/// Errors produced by the updater HTTPS transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadError {
    InvalidUrl(String),
    HttpsRequired(String),
    Header(String),
    TooManyRedirects(usize),
    HttpStatus(u16),
    SizeExceeded { limit: u64, actual: u64 },
    Timeout(String),
    Transport(String),
    Callback(String),
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid updater URL: {msg}"),
            Self::HttpsRequired(url) => {
                write!(f, "updater requires https:// (refused {url})")
            }
            Self::Header(msg) => write!(f, "invalid updater request header: {msg}"),
            Self::TooManyRedirects(max) => write!(f, "too many redirects (limit {max})"),
            Self::HttpStatus(code) => write!(f, "server returned HTTP {code}"),
            Self::SizeExceeded { limit, actual } => {
                write!(f, "response body exceeds limit ({actual} > {limit} bytes)")
            }
            Self::Timeout(msg) => write!(f, "updater request timed out: {msg}"),
            Self::Transport(msg) => write!(f, "updater transport error: {msg}"),
            Self::Callback(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for DownloadError {}

/// Validate an updater URL (must be `https://` with a host and no credentials).
pub fn validate_https_url(url: &Url) -> Result<(), DownloadError> {
    validate_url(url, true)
}

fn validate_url(url: &Url, require_https: bool) -> Result<(), DownloadError> {
    let scheme_ok = if require_https {
        url.scheme() == "https"
    } else {
        matches!(url.scheme(), "http" | "https")
    };
    if !scheme_ok {
        return Err(DownloadError::HttpsRequired(url.as_str().to_owned()));
    }
    if url.host().is_none() {
        return Err(DownloadError::InvalidUrl("URL has no host".to_owned()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(DownloadError::InvalidUrl(
            "URL must not contain embedded credentials".to_owned(),
        ));
    }
    Ok(())
}

fn sanitize_headers(raw: &[(String, String)]) -> Result<HeaderMap, DownloadError> {
    let mut headers = HeaderMap::new();
    for (name, value) in raw {
        let header_name = HeaderName::from_bytes(name.trim().as_bytes())
            .map_err(|error| DownloadError::Header(format!("{name:?}: {error}")))?;
        if matches!(
            header_name,
            header::HOST
                | header::CONTENT_LENGTH
                | header::TRANSFER_ENCODING
                | header::CONNECTION
                | header::UPGRADE
                | header::PROXY_AUTHORIZATION
                | header::COOKIE
                | header::TE
                | header::TRAILER
        ) || header_name.as_str().eq_ignore_ascii_case("keep-alive")
        {
            continue;
        }
        let header_value = HeaderValue::from_str(value)
            .map_err(|error| DownloadError::Header(format!("{name}: {error}")))?;
        headers.append(header_name, header_value);
    }
    Ok(headers)
}

fn resolve_redirect(
    current: &Url,
    location: &str,
    require_https: bool,
) -> Result<Url, DownloadError> {
    let mut next = current
        .join(location)
        .map_err(|error| DownloadError::InvalidUrl(format!("invalid redirect target: {error}")))?;
    next.set_fragment(None);
    validate_url(&next, require_https)?;
    Ok(next)
}

/// Synchronously download a bounded payload over HTTPS using the shared Tokio runtime.
pub fn download_bytes(url: &Url, options: &DownloadOptions) -> Result<Vec<u8>, DownloadError> {
    let mut out = Vec::new();
    download_streaming(
        url,
        options,
        |_| Ok(()),
        |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    Ok(out)
}

/// Synchronously stream a bounded HTTPS download, invoking `on_start` once with
/// `Content-Length` (if present) and `on_chunk` for each received body chunk.
pub fn download_streaming<FStart, FChunk>(
    url: &Url,
    options: &DownloadOptions,
    on_start: FStart,
    on_chunk: FChunk,
) -> Result<u64, DownloadError>
where
    FStart: FnMut(Option<u64>) -> Result<(), String>,
    FChunk: FnMut(&[u8]) -> Result<(), String>,
{
    let runtime = crate::shared_runtime()
        .ok_or_else(|| DownloadError::Transport("shared I/O runtime unavailable".to_owned()))?;
    runtime.block_on(download_streaming_async(
        url, options, true, on_start, on_chunk,
    ))
}

async fn download_streaming_async<FStart, FChunk>(
    initial_url: &Url,
    options: &DownloadOptions,
    require_https: bool,
    on_start: FStart,
    on_chunk: FChunk,
) -> Result<u64, DownloadError>
where
    FStart: FnMut(Option<u64>) -> Result<(), String>,
    FChunk: FnMut(&[u8]) -> Result<(), String>,
{
    let client = crate::client()
        .map_err(|()| DownloadError::Transport("HTTP client initialization failed".to_owned()))?;
    download_with_client(
        client,
        initial_url,
        options,
        require_https,
        on_start,
        on_chunk,
    )
    .await
}

/// The download itself, over a given client so tests can trust a private CA.
async fn download_with_client<FStart, FChunk>(
    client: &reqwest::Client,
    initial_url: &Url,
    options: &DownloadOptions,
    require_https: bool,
    mut on_start: FStart,
    mut on_chunk: FChunk,
) -> Result<u64, DownloadError>
where
    FStart: FnMut(Option<u64>) -> Result<(), String>,
    FChunk: FnMut(&[u8]) -> Result<(), String>,
{
    let mut current = initial_url.clone();
    current.set_fragment(None);
    validate_url(&current, require_https)?;

    let mut headers = sanitize_headers(&options.headers)?;
    let initial_origin = current.origin();
    let deadline = Instant::now() + options.total_timeout;

    let mut response = {
        let mut hops = 0usize;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| {
                    DownloadError::Timeout("total download timeout exceeded".to_owned())
                })?;
            let wait = remaining.min(options.chunk_timeout);
            let sent = timeout(
                wait,
                client.get(current.clone()).headers(headers.clone()).send(),
            )
            .await
            .map_err(|_| {
                DownloadError::Timeout("timed out waiting for response headers".to_owned())
            })?
            .map_err(|error| DownloadError::Transport(error.to_string()))?;

            let status = sent.status();
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                && let Some(location) = sent.headers().get(header::LOCATION)
            {
                if hops >= options.max_redirects {
                    return Err(DownloadError::TooManyRedirects(options.max_redirects));
                }
                let loc = location.to_str().map_err(|_| {
                    DownloadError::InvalidUrl("non-ASCII redirect Location".to_owned())
                })?;
                let next = resolve_redirect(&current, loc, require_https)?;
                if next.origin() != initial_origin {
                    // Never forward custom headers or Authorization cross-origin.
                    headers.clear();
                }
                current = next;
                hops += 1;
                continue;
            }
            if !status.is_success() {
                return Err(DownloadError::HttpStatus(status.as_u16()));
            }
            break sent;
        }
    };

    let content_length = response.content_length();
    if let Some(len) = content_length
        && len > options.max_bytes
    {
        return Err(DownloadError::SizeExceeded {
            limit: options.max_bytes,
            actual: len,
        });
    }
    on_start(content_length).map_err(DownloadError::Callback)?;

    let mut downloaded = 0u64;
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| DownloadError::Timeout("total download timeout exceeded".to_owned()))?;
        let wait = remaining.min(options.chunk_timeout);
        let maybe_chunk = timeout(wait, response.chunk())
            .await
            .map_err(|_| DownloadError::Timeout("timed out waiting for response chunk".to_owned()))?
            .map_err(|error| DownloadError::Transport(error.to_string()))?;
        let Some(chunk) = maybe_chunk else {
            break;
        };
        if chunk.is_empty() {
            continue;
        }
        let next_total =
            downloaded
                .checked_add(chunk.len() as u64)
                .ok_or(DownloadError::SizeExceeded {
                    limit: options.max_bytes,
                    actual: u64::MAX,
                })?;
        if next_total > options.max_bytes {
            return Err(DownloadError::SizeExceeded {
                limit: options.max_bytes,
                actual: next_total,
            });
        }
        on_chunk(&chunk).map_err(DownloadError::Callback)?;
        downloaded = next_total;
    }

    Ok(downloaded)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_server(
        handler: impl Fn(String) -> Vec<u8> + Send + Sync + 'static,
    ) -> (Url, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let resp = handler(req);
                    let _ = stream.write_all(&resp).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (Url::parse(&format!("http://{addr}/")).unwrap(), task)
    }

    #[test]
    fn public_api_rejects_http_and_credentials_and_https_to_http_downgrade() {
        let opts = DownloadOptions::new(1024);
        let http = Url::parse("http://updates.example.com/latest.json").unwrap();
        assert!(matches!(
            download_bytes(&http, &opts),
            Err(DownloadError::HttpsRequired(_))
        ));

        let creds = Url::parse("https://user:pass@updates.example.com/latest.json").unwrap();
        assert!(matches!(
            download_bytes(&creds, &opts),
            Err(DownloadError::InvalidUrl(_))
        ));

        let https = Url::parse("https://updates.example.com/latest.json").unwrap();
        assert!(matches!(
            resolve_redirect(&https, "http://cdn.example.com/app.bin", true),
            Err(DownloadError::HttpsRequired(_))
        ));
        assert!(resolve_redirect(&https, "https://cdn.example.com/app.bin", true).is_ok());
    }

    #[test]
    fn streams_body_strips_cross_origin_headers_and_enforces_redirect_size_and_timeout_bounds() {
        let runtime = crate::shared_runtime().expect("shared runtime");
        runtime.block_on(async {
            // 1. Cross-origin redirect strips Authorization and custom headers.
            let captured_cdn_req = Arc::new(Mutex::new(String::new()));
            let captured_clone = Arc::clone(&captured_cdn_req);
            let (cdn_url, cdn_task) = spawn_server(move |req| {
                *captured_clone.lock().unwrap() = req;
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world"
                    .to_vec()
            })
            .await;

            let cdn_target = cdn_url.join("release.bin").unwrap().to_string();
            let (origin_url, origin_task) = spawn_server(move |_req| {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {cdn_target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .into_bytes()
            })
            .await;

            let mut opts = DownloadOptions::new(1024);
            opts.headers = vec![
                ("Authorization".into(), "Bearer secret-token".into()),
                ("X-Custom-Header".into(), "private".into()),
                ("Host".into(), "evil.example".into()),
            ];
            let mut got = Vec::new();
            let mut started_len = None;
            let total = download_streaming_async(
                &origin_url.join("latest.json").unwrap(),
                &opts,
                false,
                |len| {
                    started_len = len;
                    Ok(())
                },
                |chunk| {
                    got.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(total, 11);
            assert_eq!(started_len, Some(11));
            assert_eq!(got, b"hello world");
            let cdn_req = captured_cdn_req.lock().unwrap().to_ascii_lowercase();
            assert!(!cdn_req.contains("authorization:"), "leaked Authorization:\n{cdn_req}");
            assert!(!cdn_req.contains("x-custom-header:"), "leaked custom header:\n{cdn_req}");
            origin_task.abort();
            cdn_task.abort();

            // 2. Redirect loop hits max_redirects.
            let (loop_url, loop_task) = spawn_server(move |_req| {
                b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec()
            })
            .await;
            let mut loop_opts = DownloadOptions::new(1024);
            loop_opts.max_redirects = 3;
            let err = download_streaming_async(
                &loop_url,
                &loop_opts,
                false,
                |_| Ok(()),
                |_| Ok(()),
            )
            .await
            .unwrap_err();
            assert_eq!(err, DownloadError::TooManyRedirects(3));
            loop_task.abort();

            // 3. Size ceiling aborts oversized stream (even without Content-Length).
            let (big_url, big_task) = spawn_server(move |_req| {
                let mut resp = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
                resp.extend_from_slice(&vec![b'A'; 4096]);
                resp
            })
            .await;
            let big_opts = DownloadOptions::new(512);
            let err = download_streaming_async(
                &big_url,
                &big_opts,
                false,
                |_| Ok(()),
                |_| Ok(()),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, DownloadError::SizeExceeded { limit: 512, .. }));
            big_task.abort();

            // 4. Stall timeout aborts stalled connection.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stall_addr = listener.local_addr().unwrap();
            let stall_task = tokio::spawn(async move {
                if let Ok((mut stream, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });
            let mut stall_opts = DownloadOptions::new(1024);
            stall_opts.chunk_timeout = Duration::from_millis(120);
            stall_opts.total_timeout = Duration::from_secs(2);
            let stall_url = Url::parse(&format!("http://{stall_addr}/stall")).unwrap();
            let err = download_streaming_async(
                &stall_url,
                &stall_opts,
                false,
                |_| Ok(()),
                |_| Ok(()),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, DownloadError::Timeout(_)));
            stall_task.abort();
        });
    }

    /// A throwaway CA and a TLS server certificate it signed for `host`.
    struct TestPki {
        ca_pem: String,
        server_chain: Vec<rustls::pki_types::CertificateDer<'static>>,
        server_key: rustls::pki_types::PrivateKeyDer<'static>,
    }

    fn test_pki(host: &str) -> TestPki {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "oxreact test ca");
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![host.to_owned()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();
        TestPki {
            ca_pem: ca.pem(),
            server_chain: vec![leaf.der().clone()],
            server_key: rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
        }
    }

    /// An HTTPS server on 127.0.0.1 answering every request with `respond`'s bytes.
    async fn spawn_tls_server(
        pki: &TestPki,
        respond: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
    ) -> (Url, tokio::task::JoinHandle<()>) {
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(pki.server_chain.clone(), pki.server_key.clone_key())
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let respond = Arc::new(respond);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let (acceptor, respond) = (acceptor.clone(), Arc::clone(&respond));
                tokio::spawn(async move {
                    // A client that rejects the certificate ends the handshake here.
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 8192];
                    let n = tls.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let _ = tls.write_all(&respond(&request)).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        (
            Url::parse(&format!("https://localhost:{port}/")).unwrap(),
            task,
        )
    }

    fn client_trusting(ca_pem: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
            .build()
            .unwrap()
    }

    const BODY: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nmanifest";

    async fn fetch(client: &reqwest::Client, url: &Url) -> (Result<u64, DownloadError>, Vec<u8>) {
        let mut got = Vec::new();
        let result = download_with_client(
            client,
            url,
            &DownloadOptions::new(1024),
            true,
            |_| Ok(()),
            |chunk| {
                got.extend_from_slice(chunk);
                Ok(())
            },
        )
        .await;
        (result, got)
    }

    #[test]
    fn https_download_needs_a_certificate_chain_the_client_trusts_for_that_host() {
        let runtime = crate::shared_runtime().expect("shared runtime");
        runtime.block_on(async {
            let pki = test_pki("localhost");
            let (url, server) = spawn_tls_server(&pki, |_| BODY.to_vec()).await;

            // The client trusts the issuing CA: the body arrives.
            let (result, got) = fetch(&client_trusting(&pki.ca_pem), &url).await;
            assert_eq!(result, Ok(8));
            assert_eq!(got, b"manifest");

            // A network attacker's certificate, from a CA the client was never
            // given, is refused before any byte reaches the callbacks.
            let attacker = test_pki("localhost");
            let (result, got) = fetch(&client_trusting(&attacker.ca_pem), &url).await;
            assert!(
                matches!(result, Err(DownloadError::Transport(_))),
                "{result:?}"
            );
            assert!(got.is_empty());

            // A client with no private CA at all (the shipped configuration)
            // refuses it too.
            let system_roots = reqwest::Client::builder().no_proxy().build().unwrap();
            let (result, got) = fetch(&system_roots, &url).await;
            assert!(
                matches!(result, Err(DownloadError::Transport(_))),
                "{result:?}"
            );
            assert!(got.is_empty());
            server.abort();

            // A certificate the trusted CA issued for another host is refused.
            let other_host = test_pki("not-localhost.example");
            let (url, server) = spawn_tls_server(&other_host, |_| BODY.to_vec()).await;
            let (result, got) = fetch(&client_trusting(&other_host.ca_pem), &url).await;
            assert!(
                matches!(result, Err(DownloadError::Transport(_))),
                "{result:?}"
            );
            assert!(got.is_empty());
            server.abort();
        });
    }

    #[test]
    fn an_https_redirect_to_plain_http_is_refused_without_contacting_that_server() {
        let runtime = crate::shared_runtime().expect("shared runtime");
        runtime.block_on(async {
            let contacted = Arc::new(Mutex::new(false));
            let seen = Arc::clone(&contacted);
            let (plain, plain_task) = spawn_server(move |_| {
                *seen.lock().unwrap() = true;
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nevil".to_vec()
            })
            .await;
            let pki = test_pki("localhost");
            let target = plain.to_string();
            let (url, server) = spawn_tls_server(&pki, move |_| {
                format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .into_bytes()
            })
            .await;
            let (result, got) = fetch(&client_trusting(&pki.ca_pem), &url).await;
            assert!(matches!(result, Err(DownloadError::HttpsRequired(_))), "{result:?}");
            assert!(got.is_empty());
            assert!(!*contacted.lock().unwrap(), "the http target must never be requested");
            server.abort();
            plain_task.abort();
        });
    }
}
