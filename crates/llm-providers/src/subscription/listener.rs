//! The loopback callback listener: one ephemeral port per sign-in, one
//! accepted callback, parsed into [`CallbackParams`].
//!
//! Both sign-in surfaces — the CLI's `oxagent auth chatgpt` and the gateway's
//! `/api/v1/provider-config/chatgpt/auth/start` — host this through the same
//! plumbing so the wire behavior (read bounds, timeouts, the fixed callback
//! path, the "keep waiting on a stray probe" rule) cannot drift between them.
//! Hosting policy differs per surface and stays there: the CLI parks a
//! terminal, the gateway parks a task; neither decision belongs in the
//! protocol layer.

use std::time::Duration;

use shared::error::{Error, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::flow::{CallbackParams, CALLBACK_PATH};

/// How long the listener waits for the browser round trip. The sign-in is
/// interactive; five minutes covers a slow approve without parking the host
/// on a port that will never see a callback.
pub const CALLBACK_WAIT_SECONDS: u64 = 300;
/// One HTTP read on the callback socket.
const READ_TIMEOUT_SECONDS: u64 = 10;
/// A request larger than this is not a callback.
const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// A bound callback socket and the exact redirect URI the flow must present
/// to both the authorization request and the token exchange.
pub struct BoundCallback {
    pub listener: tokio::net::TcpListener,
    pub redirect_uri: String,
}

/// Bind the loopback callback socket on an ephemeral port and derive the
/// redirect URI from what actually bound — the port is only known after the
/// bind, and the same value must be handed to `begin` and `exchange`.
pub async fn bind_callback() -> Result<BoundCallback> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    Ok(BoundCallback {
        redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
        listener,
    })
}

/// Accept connections until the real callback arrives, then return its
/// parsed parameters. Anything else — a favicon fetch, a port probe — is
/// answered and skipped, so a stray request cannot consume the sign-in.
/// Errors if no callback lands within [`CALLBACK_WAIT_SECONDS`].
pub async fn wait_for_callback(listener: tokio::net::TcpListener) -> Result<CallbackParams> {
    let deadline = Duration::from_secs(CALLBACK_WAIT_SECONDS);
    loop {
        let waited = tokio::time::timeout(deadline, listener.accept()).await;
        let (stream, _) = waited.map_err(|_| {
            Error::Config(format!(
                "no ChatGPT sign-in callback arrived within {CALLBACK_WAIT_SECONDS} s; \
                 start the sign-in again"
            ))
        })??;
        match read_callback(stream).await? {
            Some(params) => return Ok(params),
            // Not the callback path (favicon, a probe): keep waiting.
            None => continue,
        }
    }
}

/// Read one HTTP request off the callback socket and turn it into
/// [`CallbackParams`] when it targets the callback path.
async fn read_callback(mut stream: tokio::net::TcpStream) -> Result<Option<CallbackParams>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let read = match tokio::time::timeout(
            Duration::from_secs(READ_TIMEOUT_SECONDS),
            stream.read(&mut chunk),
        )
        .await
        {
            // A client that stalls mid-request is a probe, not a callback —
            // answer nothing and keep listening.
            Err(_elapsed) => return Ok(None),
            Ok(read) => read?,
        };
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > MAX_REQUEST_BYTES {
            return Ok(None);
        }
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let request_line = head.lines().next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let _method = parts.next();
    let Some(target) = parts.next() else {
        write_response(&mut stream, "400 Bad Request", "<p>Unreadable request.</p>").await?;
        return Ok(None);
    };
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    if path != CALLBACK_PATH {
        write_response(
            &mut stream,
            "404 Not Found",
            "<p>Not the sign-in callback path.</p>",
        )
        .await?;
        return Ok(None);
    }
    write_response(
        &mut stream,
        "200 OK",
        "<html><body><h3>Sign-in received.</h3><p>Return to OxAgent to continue.</p></body></html>",
    )
    .await?;
    Ok(Some(callback_params_from_query(query)))
}

async fn write_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body: &str,
) -> Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \
         {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

/// Parse the callback's query string. Unknown parameters are ignored — the
/// provider may append more — and a pair without `=` carries no value we
/// consume.
fn callback_params_from_query(query: &str) -> CallbackParams {
    let mut params = CallbackParams::default();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = percent_decode(value);
        match key {
            "code" => params.code = Some(value),
            "state" => params.state = Some(value),
            "client_id" => params.client_id = Some(value),
            "scope" => params.scope = Some(value),
            "error" => params.error = Some(value),
            "error_description" => params.error_description = Some(value),
            _ => {}
        }
    }
    params
}

/// Percent-decode a query value. `+` decodes to a space (form encoding), a
/// truncated or non-hex escape stays literal — the token endpoint, not this
/// parser, is the authority on whether the value is usable.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => match (
                hex_digit(bytes.get(index + 1)),
                hex_digit(bytes.get(index + 2)),
            ) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    index += 3;
                }
                // A truncated or non-hex escape stays literal rather than
                // losing data.
                _ => {
                    out.push(b'%');
                    index += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: Option<&u8>) -> Option<u8> {
    match byte {
        Some(b @ b'0'..=b'9') => Some(b - b'0'),
        Some(b @ b'a'..=b'f') => Some(b - b'a' + 10),
        Some(b @ b'A'..=b'F') => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The connect target for a bound redirect URI: scheme and path off,
    /// `127.0.0.1:<port>` left.
    fn host_of(redirect_uri: &str) -> String {
        redirect_uri
            .trim_start_matches("http://")
            .trim_end_matches(CALLBACK_PATH)
            .to_string()
    }

    #[test]
    fn percent_decode_handles_escapes_and_plus() {
        assert_eq!(percent_decode("a%20b+c"), "a b c");
        assert_eq!(percent_decode("%7Ex"), "~x");
        assert_eq!(percent_decode("plain"), "plain");
        // A truncated or invalid escape stays literal rather than losing data.
        assert_eq!(percent_decode("tail%"), "tail%");
        assert_eq!(percent_decode("bad%zz"), "bad%zz");
        assert_eq!(percent_decode("short%2"), "short%2");
    }

    #[test]
    fn callback_query_parses_known_params_and_ignores_extras() {
        let params = callback_params_from_query(
            "code=abc-123&state=st%2Fate&client_id=oaiapp_x&scope=openid+email&\
             error=&error_description=User%20declined&extra=1",
        );
        assert_eq!(params.code.as_deref(), Some("abc-123"));
        assert_eq!(params.state.as_deref(), Some("st/ate"));
        assert_eq!(params.client_id.as_deref(), Some("oaiapp_x"));
        assert_eq!(params.scope.as_deref(), Some("openid email"));
        // An explicitly empty value is present-but-empty, not absent: the
        // flow's decline check treats an error param as authoritative.
        assert_eq!(params.error.as_deref(), Some(""));
        assert_eq!(params.error_description.as_deref(), Some("User declined"));
    }

    #[test]
    fn a_pair_without_equals_is_skipped() {
        let params = callback_params_from_query("bare&code=abc");
        assert_eq!(params.code.as_deref(), Some("abc"));
        assert_eq!(params.state, None);
    }

    #[test]
    fn a_declined_consent_is_visible_in_the_params() {
        let params = callback_params_from_query(
            "error=access_denied&error_description=Operator%20said%20no",
        );
        assert_eq!(params.error.as_deref(), Some("access_denied"));
        assert_eq!(
            params.error_description.as_deref(),
            Some("Operator said no")
        );
    }

    #[tokio::test]
    async fn a_real_callback_socket_parses_into_params() {
        let bound = bind_callback().await.expect("bind");
        assert!(bound.redirect_uri.starts_with("http://127.0.0.1:"));
        assert!(bound.redirect_uri.ends_with(CALLBACK_PATH));

        let reader = tokio::spawn(wait_for_callback(bound.listener));
        let host = host_of(&bound.redirect_uri);
        let mut client = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        client
            .write_all(
                b"GET /auth/callback?code=xyz&state=s%2F1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            )
            .await
            .expect("write");
        let params = reader.await.expect("join").expect("params");
        assert_eq!(params.code.as_deref(), Some("xyz"));
        assert_eq!(params.state.as_deref(), Some("s/1"));
    }

    #[tokio::test]
    async fn a_stray_probe_does_not_consume_the_sign_in() {
        let bound = bind_callback().await.expect("bind");
        let host = host_of(&bound.redirect_uri);
        let reader = tokio::spawn(wait_for_callback(bound.listener));

        let mut client = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        client
            .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .expect("write favicon probe");
        // One request per connection: the probe's connection is answered and
        // dropped; the browser's real callback arrives on its own.
        drop(client);
        let mut client = tokio::net::TcpStream::connect(&host)
            .await
            .expect("reconnect");
        client
            .write_all(b"GET /auth/callback?code=late HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .expect("write callback");
        let params = reader.await.expect("join").expect("params");
        assert_eq!(params.code.as_deref(), Some("late"));
    }
}
