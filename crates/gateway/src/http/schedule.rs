use chrono::{DateTime, Utc};
use shared::error::Result;

pub(super) fn next_scheduled_time(expression: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
    runtime::next_scheduled_time(expression, after)
}

pub(super) fn validate_schedule_expression(expression: &str) -> Result<()> {
    runtime::validate_schedule_expression(expression)
}
