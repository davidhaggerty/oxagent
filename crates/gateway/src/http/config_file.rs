//! Raw config-file editor: read and write `config.toml` as text.
//!
//! Settings dials cover the knobs that earned a control; the file covers the
//! rest (`[security] extra_child_path_dirs`, a provider detail, an agent
//! roster entry). Without this route the only way to reach those was a
//! terminal and `$EDITOR`, which is exactly the reach the desktop should not
//! require.
//!
//! A save is validated and prepared before replacing the file, so a rejected
//! edit never becomes the startup document, even briefly.

use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;

use super::{
    error::{json_error, json_value},
    TransportState,
};

#[derive(Debug, Deserialize)]
pub(super) struct ConfigFileUpdate {
    contents: String,
}

/// `{ path, contents }` — the editor names the file it is saving to, and a
/// dev instance and an installed app both get their own answer.
fn config_file_payload(path: &std::path::Path, contents: &str) -> serde_json::Value {
    serde_json::json!({
        "path": path.display().to_string(),
        "contents": contents,
        "warning": config::Config::parse_text(contents, path).is_err().then_some(
            "The gateway rejected this on-disk config. It is serving the last applied settings. Save a corrected version to clear this warning."
        ),
    })
}

pub(super) async fn get_config_file(State(state): State<TransportState>) -> Response {
    let path = state.config_path.to_path_buf();
    match std::fs::read_to_string(&path) {
        Ok(contents) => json_value(config_file_payload(&path, &contents)),
        Err(error) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not read {}: {error}", path.display()),
        ),
    }
}

pub(super) async fn update_config_file(
    State(state): State<TransportState>,
    Json(request): Json<ConfigFileUpdate>,
) -> Response {
    let path = state.config_path.to_path_buf();
    let result = async {
        let config = config::Config::parse_text(&request.contents, &path)?;
        state
            .runtime
            .reload(runtime::ConfigEdit::WriteText {
                config,
                bytes: request.contents.as_bytes().to_vec(),
            })
            .await
    }
    .await;
    match result {
        Ok(_) => json_value(config_file_payload(&path, &request.contents)),
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn writing_keeps_the_config_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "before").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        config::write_private_config(&path, b"after").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the save widened the config mode");
        }
        // No temp file is left behind for the watcher to trip on.
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }
}
