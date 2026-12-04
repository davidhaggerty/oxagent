//! The session-route round-trip the CLI's session arms share.
//!
//! Every arm that reads or writes a session route spells the same shape:
//! the config, the config path, the method, the session's path, the body,
//! and the base URL. `SessionRoute` is the one authority for that shape —
//! an arm states the method, the route, and the body, and the path is
//! composed here.

use super::*;

use crate::cli_util::print_json_or;
use crate::gateway_client::gateway_json;

/// The gateway round-trip for one session's routes: the config, the config
/// path, the session, and the base URL.
pub(crate) struct SessionRoute<'a> {
    config: &'a config::Config,
    config_path: &'a Path,
    session: &'a str,
    base_url: Option<String>,
}

impl<'a> SessionRoute<'a> {
    pub(crate) fn new(
        config: &'a config::Config,
        config_path: &'a Path,
        session: &'a str,
        base_url: Option<String>,
    ) -> Self {
        Self {
            config,
            config_path,
            session,
            base_url,
        }
    }

    /// The one call shape: a method, a route under the session, and a body.
    pub(crate) async fn call(
        &self,
        method: reqwest::Method,
        route: &str,
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        gateway_json(
            self.config,
            Some(self.config_path),
            method,
            &sessions_endpoint(self.session, route),
            body,
            self.base_url.clone(),
        )
        .await
    }

    /// The same round-trip with the `--json`/prose tail attached.
    pub(crate) async fn read(
        &self,
        method: reqwest::Method,
        route: &str,
        body: Option<serde_json::Value>,
        json: bool,
        printer: impl FnOnce(&serde_json::Value),
    ) -> anyhow::Result<()> {
        let value = self.call(method, route, body).await?;
        print_json_or(&value, json, printer)
    }
}
