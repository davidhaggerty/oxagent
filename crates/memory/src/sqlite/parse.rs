use super::*;
pub(crate) fn json_string<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|error| Error::Memory(format!("failed to serialize JSON payload: {error}")))
}

pub(crate) fn timestamp_string(value: &Timestamp) -> String {
    value.to_rfc3339()
}

pub(crate) fn opt_timestamp_string(value: Option<&Timestamp>) -> Option<String> {
    value.map(timestamp_string)
}

pub(crate) fn parse_timestamp(value: &str) -> std::result::Result<Timestamp, rusqlite::Error> {
    match chrono::DateTime::parse_from_rfc3339(value) {
        Ok(timestamp) => Ok(timestamp.with_timezone(&chrono::Utc)),
        Err(rfc3339_error) => {
            // Legacy rows written by a pre-RFC3339 writer may carry a naive
            // Space-separated `%Y-%m-%d %H:%M:%S` timestamp (a
            // Cancelled run's `finished_at` from the binary was
            // `'2026-08-11 08:27:06'` — 19 bytes — and every command loading
            // that run (results, analytics, discrimination) errored with a
            // cryptic "premature end of input"). Interpret the naive value as
            // UTC; the lossy tradeoff is accepted so legacy rows stay
            // readable instead of breaking whole-command reads.
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .map(|naive| {
                    chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc)
                })
                .map_err(|_| {
                    rusqlite::Error::FromSqlConversionFailure(
                        value.len(),
                        rusqlite::types::Type::Text,
                        Box::new(rfc3339_error),
                    )
                })
        }
    }
}

pub(crate) fn opt_parsed_timestamp(
    value: Option<String>,
) -> std::result::Result<Option<Timestamp>, rusqlite::Error> {
    value
        .map(|timestamp| parse_timestamp(&timestamp))
        .transpose()
}

pub(crate) fn parse_json_map(
    value: &str,
) -> std::result::Result<std::collections::HashMap<String, serde_json::Value>, rusqlite::Error> {
    parse_json(value)
}

pub(crate) fn parse_json_vec<T: DeserializeOwned>(
    value: &str,
) -> std::result::Result<Vec<T>, rusqlite::Error> {
    parse_json(value)
}

pub(crate) fn parse_json_value(
    value: &str,
) -> std::result::Result<serde_json::Value, rusqlite::Error> {
    parse_json(value)
}

pub(crate) fn parse_optional_json<T: DeserializeOwned>(
    value: Option<String>,
) -> std::result::Result<Option<T>, rusqlite::Error> {
    value.map(|inner| parse_json(&inner)).transpose()
}

pub(crate) fn parse_json<T: DeserializeOwned>(
    value: &str,
) -> std::result::Result<T, rusqlite::Error> {
    serde_json::from_str(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            value.len(),
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

pub(crate) fn message_role(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
        MessageRole::System => "system",
    }
}

pub(crate) fn parse_message_role(value: &str) -> std::result::Result<MessageRole, rusqlite::Error> {
    match value {
        "user" => Ok(MessageRole::User),
        "assistant" => Ok(MessageRole::Assistant),
        "tool" => Ok(MessageRole::Tool),
        "system" => Ok(MessageRole::System),
        _ => Err(invalid_enum("message role", value)),
    }
}

pub(crate) fn checklist_status(status: ChecklistStatus) -> &'static str {
    match status {
        ChecklistStatus::Pending => "pending",
        ChecklistStatus::InProgress => "in_progress",
        ChecklistStatus::Done => "done",
        ChecklistStatus::Blocked => "blocked",
    }
}

pub(crate) fn parse_checklist_status(
    value: &str,
) -> std::result::Result<ChecklistStatus, rusqlite::Error> {
    match value {
        "pending" => Ok(ChecklistStatus::Pending),
        "in_progress" => Ok(ChecklistStatus::InProgress),
        "done" => Ok(ChecklistStatus::Done),
        "blocked" => Ok(ChecklistStatus::Blocked),
        _ => Err(invalid_enum("checklist status", value)),
    }
}

pub(crate) fn inbox_status(status: InboxStatus) -> &'static str {
    status.as_str()
}

pub(crate) fn parse_inbox_status(value: &str) -> std::result::Result<InboxStatus, rusqlite::Error> {
    match value {
        "pending" => Ok(InboxStatus::Pending),
        "processed" => Ok(InboxStatus::Processed),
        "failed" => Ok(InboxStatus::Failed),
        _ => Err(invalid_enum("inbox status", value)),
    }
}

pub(crate) fn worker_status(status: WorkerStatus) -> &'static str {
    match status {
        WorkerStatus::Idle => "idle",
        WorkerStatus::Planning => "planning",
        WorkerStatus::Running => "running",
        WorkerStatus::Blocked => "blocked",
    }
}

pub(crate) fn parse_worker_status(
    value: &str,
) -> std::result::Result<WorkerStatus, rusqlite::Error> {
    match value {
        "idle" => Ok(WorkerStatus::Idle),
        "planning" => Ok(WorkerStatus::Planning),
        "running" => Ok(WorkerStatus::Running),
        "blocked" => Ok(WorkerStatus::Blocked),
        _ => Err(invalid_enum("worker status", value)),
    }
}

pub(crate) fn scheduled_delivery(delivery: ScheduledTaskDelivery) -> &'static str {
    match delivery {
        ScheduledTaskDelivery::Task => "task",
        ScheduledTaskDelivery::Inbox => "inbox",
    }
}

pub(crate) fn parse_scheduled_delivery(
    value: &str,
) -> std::result::Result<ScheduledTaskDelivery, rusqlite::Error> {
    match value {
        "task" => Ok(ScheduledTaskDelivery::Task),
        "inbox" => Ok(ScheduledTaskDelivery::Inbox),
        _ => Err(invalid_enum("scheduled delivery", value)),
    }
}

pub(crate) fn agent_command_approval_status(status: AgentCommandApprovalStatus) -> &'static str {
    match status {
        AgentCommandApprovalStatus::Pending => "pending",
        AgentCommandApprovalStatus::Approved => "approved",
        AgentCommandApprovalStatus::Denied => "denied",
        AgentCommandApprovalStatus::TimedOut => "timed_out",
    }
}

pub(crate) fn parse_agent_command_approval_status(
    value: &str,
) -> std::result::Result<AgentCommandApprovalStatus, rusqlite::Error> {
    match value {
        "pending" => Ok(AgentCommandApprovalStatus::Pending),
        "approved" => Ok(AgentCommandApprovalStatus::Approved),
        "denied" => Ok(AgentCommandApprovalStatus::Denied),
        "timed_out" => Ok(AgentCommandApprovalStatus::TimedOut),
        _ => Err(invalid_enum("agent command approval status", value)),
    }
}

pub(crate) fn invalid_enum(kind: &'static str, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        value.len(),
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid {kind}: {value}"),
        )),
    )
}

pub(crate) fn feedback_rating(rating: FeedbackRating) -> &'static str {
    match rating {
        FeedbackRating::Positive => "positive",
        FeedbackRating::Negative => "negative",
    }
}

pub(crate) fn parse_feedback_rating(
    value: &str,
) -> std::result::Result<FeedbackRating, rusqlite::Error> {
    match value {
        "positive" => Ok(FeedbackRating::Positive),
        "negative" => Ok(FeedbackRating::Negative),
        _ => Err(invalid_enum("feedback rating", value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_timestamp_accepts_rfc3339() {
        let ts = parse_timestamp("2026-08-11T06:12:02.965467+00:00").unwrap();
        assert_eq!(ts.to_rfc3339(), "2026-08-11T06:12:02.965467+00:00");
    }

    #[test]
    fn parse_timestamp_accepts_legacy_space_separated_as_utc() {
        let ts = parse_timestamp("2026-08-11 08:27:06").unwrap();
        assert_eq!(ts.to_rfc3339(), "2026-08-11T08:27:06+00:00");
    }

    #[test]
    fn parse_timestamp_still_rejects_garbage() {
        assert!(parse_timestamp("not a timestamp").is_err());
        assert!(parse_timestamp("").is_err());
    }
}
