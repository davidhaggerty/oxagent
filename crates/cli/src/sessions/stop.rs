use super::*;
use crate::cli_util::percent_encode_query;
use crate::gateway_client::GatewayHttpError;
use reqwest::{Method, StatusCode};
use serde_json::json;

#[derive(serde::Deserialize)]
struct SessionRunLookup {
    active_run: Option<ActiveRunIdentity>,
}

#[derive(serde::Deserialize)]
struct ActiveRunIdentity {
    run_id: String,
    generation_id: Option<u64>,
}

pub(super) fn encode_session_id(session: &str) -> anyhow::Result<String> {
    if matches!(session, "" | "." | "..") {
        anyhow::bail!("Invalid session ID: {session:?}");
    }
    Ok(percent_encode_query(session))
}

pub(super) async fn stop(
    route: &SessionRoute<'_>,
    session: &str,
    json: bool,
) -> anyhow::Result<()> {
    let snapshot = route
        .call(Method::GET, "oxloop?detail=false&limit=0", None)
        .await?;
    if let Some(error) = snapshot.get("error").and_then(serde_json::Value::as_str) {
        anyhow::bail!("{error}");
    }
    let lookup: SessionRunLookup = serde_json::from_value(snapshot)?;
    let Some(run) = lookup.active_run else {
        return report_stop(session, None, "no-active-run", None, json);
    };
    let outcome = cancel_active_run(route, &run).await?;
    report_stop(
        session,
        Some(&run),
        if outcome.is_none() {
            "cancelled"
        } else {
            "refused"
        },
        outcome.as_deref(),
        json,
    )?;
    if outcome.is_some() {
        anyhow::bail!("Session stop refused");
    }
    Ok(())
}

async fn cancel_active_run(
    route: &SessionRoute<'_>,
    run: &ActiveRunIdentity,
) -> anyhow::Result<Option<String>> {
    let Some(generation) = run.generation_id else {
        return Ok(Some(
            "The gateway did not identify the run's generation".into(),
        ));
    };
    let endpoint = format!(
        "oxloop/cancel?expected_generation={generation}&expected_run_id={}",
        percent_encode_query(&run.run_id)
    );
    match route.call(Method::POST, &endpoint, None).await {
        Ok(value) if value["cancelled"].as_bool() == Some(true) => Ok(None),
        Ok(_) => Ok(Some("The gateway did not confirm cancellation".into())),
        Err(error)
            if error
                .downcast_ref::<GatewayHttpError>()
                .is_some_and(|error| {
                    matches!(error.status, StatusCode::CONFLICT | StatusCode::NOT_FOUND)
                }) =>
        {
            Ok(Some(error.to_string()))
        }
        Err(error) => Err(error),
    }
}

fn report_stop(
    session: &str,
    run: Option<&ActiveRunIdentity>,
    status: &str,
    error: Option<&str>,
    json_output: bool,
) -> anyhow::Result<()> {
    let value = json!({
        "session_id": session,
        "run_id": run.map(|run| &run.run_id),
        "generation": run.and_then(|run| run.generation_id),
        "status": status,
        "error": error,
    });
    print_json_or(&value, json_output, |_| {
        if let Some(run) = run {
            let generation = run
                .generation_id
                .map_or_else(|| "unknown".into(), |id| id.to_string());
            println!("{status}: run {} (generation {generation})", run.run_id);
        } else {
            println!("{status}: session {session}");
        }
        if let Some(error) = error {
            println!("{error}");
        }
    })
}

pub(super) async fn delete(
    config: &config::Config,
    config_path: &Path,
    session: &str,
    assume_yes: bool,
    json_output: bool,
) -> anyhow::Result<()> {
    let encoded = encode_session_id(session)?;
    if !crate::cli_util::confirm_destructive(
        &format!("Delete session '{session}' and all its messages? This cannot be undone."),
        assume_yes,
    ) {
        println!("Cancelled.");
        return Ok(());
    }
    let route = SessionRoute::new(config, config_path, &encoded, None);
    match route.call(Method::DELETE, "", None).await {
        Ok(result) if result["deleted"].as_bool() == Some(true) => {}
        Ok(_) => anyhow::bail!("The gateway did not confirm deletion of session {session}"),
        Err(error) if gateway_connect_failed(&error, config, &encoded) => {
            local::delete(config, session).await?;
        }
        Err(error) => return Err(error),
    }
    print_json_or(
        &json!({"session": session, "deleted": true}),
        json_output,
        |_| {
            println!("deleted session {session}");
        },
    )
}

fn gateway_connect_failed(error: &anyhow::Error, config: &config::Config, session: &str) -> bool {
    let Some(error) = error.downcast_ref::<reqwest::Error>() else {
        return false;
    };
    if !error.is_connect() || error.is_timeout() {
        return false;
    }
    // A failed connection after a redirect doesn't mean the gateway is offline.
    let gateway_url = crate::gateway_client::api_url(
        &crate::gateway_client::gateway_base_url(config),
        &sessions_endpoint(session, ""),
    );
    error.url().is_some_and(|url| url.as_str() == gateway_url)
}
