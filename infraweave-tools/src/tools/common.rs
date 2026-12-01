use anyhow::{anyhow, Result};
use env_defs::ProjectData;
use semver::Version;
use serde_json::Value;
use std::cmp::Ordering;

use crate::ToolContext;

/// Read a string field from the tool args, falling back to a context default.
pub fn arg_or_default(
    args: &Value,
    field: &str,
    default: Option<&String>,
    field_pretty: &str,
) -> Result<String> {
    if let Some(v) = args
        .get(field)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return Ok(v.to_string());
    }
    if let Some(d) = default {
        return Ok(d.clone());
    }
    Err(anyhow!(
        "missing required argument `{field}` ({field_pretty}) and no session default is set"
    ))
}

pub fn opt_str<'a>(args: &'a Value, field: &str) -> Option<&'a str> {
    args.get(field)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

pub fn project(args: &Value, ctx: &ToolContext) -> Result<String> {
    arg_or_default(
        args,
        "project_id",
        ctx.default_project.as_ref(),
        "exact InfraWeave project_id",
    )
    .or_else(|_| arg_or_default(args, "project", ctx.default_project.as_ref(), "project id"))
}

pub fn region(args: &Value, ctx: &ToolContext) -> Result<String> {
    arg_or_default(
        args,
        "region",
        ctx.default_region.as_ref(),
        "exact cloud provider region id (for AWS, use values like us-west-2 or eu-central-1)",
    )
}

pub async fn validate_project_region(
    ctx: &ToolContext,
    project_id: &str,
    region: &str,
) -> Result<()> {
    let projects: Vec<ProjectData> =
        serde_json::from_value(ctx.api.get_json("/api/v1/projects").await?)?;
    let Some(project) = projects.iter().find(|p| p.project_id == project_id) else {
        return Err(anyhow!(
            "unknown project_id `{project_id}`. Call `list_projects` and use the exact project_id."
        ));
    };
    if project.regions.iter().any(|r| r == region) {
        return Ok(());
    }
    let regions = if project.regions.is_empty() {
        "no configured regions".to_string()
    } else {
        project.regions.join(", ")
    };
    Err(anyhow!(
        "invalid region `{region}` for project_id `{project_id}`. Use one of the exact configured cloud provider region ids: {regions}"
    ))
}

pub fn environment(args: &Value, ctx: &ToolContext) -> Result<String> {
    arg_or_default(
        args,
        "environment_id",
        ctx.default_environment.as_ref(),
        "exact InfraWeave environment_id",
    )
    .or_else(|_| {
        arg_or_default(
            args,
            "environment",
            ctx.default_environment.as_ref(),
            "environment id",
        )
    })
}

pub fn track(args: &Value, ctx: &ToolContext) -> Result<String> {
    arg_or_default(
        args,
        "track",
        ctx.default_track.as_ref(),
        "release track (e.g. dev, stable)",
    )
}

/// Cut `text` to its first `head` and last `tail` characters, marking the gap.
/// Returns whether anything was cut.
///
/// Terraform puts its outcome (`Plan: 1 to add`, `Apply complete!`, errors) at
/// the end, so a plain prefix cut drops exactly the part a model needs.
pub fn head_and_tail(text: &str, head: usize, tail: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= head + tail {
        return (text.to_string(), false);
    }
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(total - tail).collect();
    let omitted = total - head - tail;
    (
        format!("{start}\n... [{omitted} characters omitted] ...\n{end}"),
        true,
    )
}

/// Render a Unix epoch in milliseconds as `YYYY-MM-DD HH:MM:SSZ` (UTC).
///
/// Deployment records carry only an epoch, and a model cannot reliably turn a
/// 13-digit number into a date, which is exactly what "when did this last
/// work" needs.
pub fn utc_timestamp(epoch_ms: u128) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1970-01-01 to a proleptic Gregorian date (Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

pub fn latest_by_semver<T, F>(items: Vec<T>, version: F) -> Option<T>
where
    F: Fn(&T) -> &str,
{
    items
        .into_iter()
        .max_by(|a, b| compare_versions(version(a), version(b)))
}

fn compare_versions(a: &str, b: &str) -> Ordering {
    match (Version::parse(a), Version::parse(b)) {
        (Ok(a_semver), Ok(b_semver)) => a_semver.cmp(&b_semver).then_with(|| a.cmp(b)),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::{head_and_tail, latest_by_semver, utc_timestamp};

    #[test]
    fn head_and_tail_leaves_short_text_alone() {
        assert_eq!(head_and_tail("short", 10, 10), ("short".to_string(), false));
    }

    #[test]
    fn head_and_tail_keeps_both_ends_and_marks_the_gap() {
        let text = format!("HEAD{}TAIL", "x".repeat(1000));
        let (out, cut) = head_and_tail(&text, 4, 4);
        assert!(cut);
        assert!(out.starts_with("HEAD"), "{out}");
        assert!(out.ends_with("TAIL"), "{out}");
        assert!(out.contains("1000 characters omitted"), "{out}");
        assert!(out.len() < 100, "{out}");
    }

    #[test]
    fn head_and_tail_counts_characters_not_bytes() {
        let text = "é".repeat(50);
        let (out, cut) = head_and_tail(&text, 10, 10);
        assert!(cut);
        assert_eq!(out.matches('é').count(), 20);
        assert!(out.contains("30 characters omitted"), "{out}");
    }

    #[test]
    fn utc_timestamp_formats_the_unix_epoch() {
        assert_eq!(utc_timestamp(0), "1970-01-01 00:00:00Z");
    }

    #[test]
    fn utc_timestamp_formats_epoch_milliseconds_as_utc() {
        // 1_757_000_000 s is 2025-09-04 15:33:20 UTC; the sub-second part is dropped.
        assert_eq!(utc_timestamp(1_757_000_000_999), "2025-09-04 15:33:20Z");
    }

    #[test]
    fn utc_timestamp_handles_a_leap_day() {
        // 2024-02-29 12:00:00 UTC
        assert_eq!(utc_timestamp(1_709_208_000_000), "2024-02-29 12:00:00Z");
    }

    #[test]
    fn latest_by_semver_handles_multi_digit_components() {
        let versions = vec!["1.9.0", "1.10.0", "1.2.0"];

        let latest = latest_by_semver(versions, |v| v).unwrap();

        assert_eq!(latest, "1.10.0");
    }

    #[test]
    fn latest_by_semver_prefers_valid_semver_over_invalid_versions() {
        let versions = vec!["banana", "1.0.0"];

        let latest = latest_by_semver(versions, |v| v).unwrap();

        assert_eq!(latest, "1.0.0");
    }
}
