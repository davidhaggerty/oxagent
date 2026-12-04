//! Raw config-file editor: read and write `config.toml` as text.
//!
//! Settings dials cover the knobs that earned a control; the file covers the
//! rest (`[security] extra_child_path_dirs`, a provider detail, an agent
//! roster entry). Without this route the only way to reach those was a
//! terminal and `$EDITOR`, which is exactly the reach the desktop should not
//! require.
//!
//! A save is validated before it lands and applied through the same
//! `ConfigEdit::ApplyPersisted` transaction the file watcher uses, so the
//! operator's own text — comments included — is what stays on disk. A refused
//! save restores the previous bytes: an invalid file left behind would fail
//! the next gateway boot, which is a far worse outcome than a rejected save.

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
    let previous = std::fs::read(&path).ok();

    if let Err(error) = write_text_keeping_mode(&path, &request.contents) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not write {}: {error}", path.display()),
        );
    }
    match crate::config_watch::apply_persisted_text(&state.runtime, &path, &request.contents).await
    {
        Ok(_) => json_value(config_file_payload(&path, &request.contents)),
        Err(error) => {
            if let Some(previous) = previous {
                let _ = write_text_keeping_mode(&path, &String::from_utf8_lossy(&previous));
            }
            json_error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

/// Write `contents` to `path` through a temp file in the same directory plus a
/// rename, carrying the existing file's permissions onto the new one.
///
/// The rename is the point: the config dir is watched (`config_watch`) and the
/// gateway may be reading the file on its next boot, so a reader must never
/// observe a half-written config. The mode copy keeps an operator's `0600`
/// config from widening to the default.
fn write_text_keeping_mode(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;

    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "config path has no parent directory",
        )
    })?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("config"),
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mode = std::fs::metadata(path).map_or(0o600, |meta| {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode()
        });
        options.mode(mode);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_keeps_the_existing_files_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "before").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        write_text_keeping_mode(&path, "after").unwrap();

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
