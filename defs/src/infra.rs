use crate::{
    deployment::{Dependency, DriftDetection},
    ExtraData,
};
use log::error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt::{self};
use std::str::FromStr;

#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Initiator {
    #[default]
    Unset,
    Reconciler(String),
    User(String),
}

impl Initiator {
    const UNSET_MARKER: &str = "Unset";
    const USER_MARKER: &str = "User | ";
    const RECONCILER_MARKER: &str = "Reconciler | ";
}

impl fmt::Display for Initiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Initiator::Unset => write!(f, "{}", Self::UNSET_MARKER),
            Initiator::User(inner) => write!(f, "{}{}", Self::USER_MARKER, inner),
            Initiator::Reconciler(inner) => write!(f, "{}{}", Self::RECONCILER_MARKER, inner),
        }
    }
}

impl Serialize for Initiator {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(&self.to_string())
    }
}

impl FromStr for Initiator {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == Self::UNSET_MARKER {
            Ok(Initiator::Unset)
        } else if let Some(inner) = s.strip_prefix(Self::USER_MARKER) {
            Ok(Initiator::User(inner.to_string()))
        } else if let Some(inner) = s.strip_prefix(Self::RECONCILER_MARKER) {
            Ok(Initiator::Reconciler(inner.to_string()))
        } else {
            Ok(Initiator::User(s.to_string()))
        }
    }
}

impl<'de> Deserialize<'de> for Initiator {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ApiInfraPayload {
    pub command: String,
    pub flags: Vec<String>,
    pub module: String,
    pub module_version: String,
    pub module_type: String,
    pub module_track: String,
    pub name: String,
    pub environment: String,
    pub deployment_id: String,
    pub project_id: String,
    pub region: String,
    pub drift_detection: DriftDetection,
    pub next_drift_check_epoch: i128,
    pub annotations: serde_json::value::Value,
    pub dependencies: Vec<Dependency>,
    pub initiated_by: Initiator,
    pub cpu: String,
    pub memory: String,
    pub reference: String,
    pub extra_data: ExtraData,
}

#[derive(Clone, serde::Serialize)]
pub struct ApiInfraPayloadWithVariables {
    pub payload: ApiInfraPayload,
    pub variables: serde_json::value::Value,
}

/// Allowlisted terraform flags that can be passed through to `run_terraform_command`.
/// Exact-match flags are checked with equality, prefix flags are checked with `starts_with`.
/// Unknown flags are dropped with a warning by `filter_allowed_flags` and rejected by `validate_flags`.
const ALLOWED_EXACT_FLAGS: &[&str] = &["-destroy", "-refresh-only"];
const ALLOWED_FLAG_PREFIXES: &[&str] = &[
    "-refresh=",
    "-target=",
    "-replace=",
    "-parallelism=",
    "-lock=",
];

pub fn is_allowed_flag(flag: &str) -> bool {
    ALLOWED_EXACT_FLAGS.contains(&flag)
        || ALLOWED_FLAG_PREFIXES
            .iter()
            .any(|prefix| flag.starts_with(prefix))
}

/// Filter flags to only those in the allowlist.
/// Unknown flags are dropped with a warning.
pub fn filter_allowed_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter(|f| {
            let allowed = is_allowed_flag(f);
            if !allowed {
                error!("Dropping unrecognized terraform flag: {}", f);
            }
            allowed
        })
        .cloned()
        .collect()
}

/// Validate that all flags are in the allowlist and have valid values.
/// Returns an error describing any unrecognized or invalid flags.
pub fn validate_flags(flags: &[String]) -> Result<(), String> {
    let unknown: Vec<&String> = flags.iter().filter(|f| !is_allowed_flag(f)).collect();

    if !unknown.is_empty() {
        return Err(format!(
            "Unrecognized terraform flags: {}. Allowed flags: {} and prefixes: {}",
            unknown
                .iter()
                .map(|f| f.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            ALLOWED_EXACT_FLAGS.join(", "),
            ALLOWED_FLAG_PREFIXES.join(", "),
        ));
    }

    // Validate individual flag values
    for flag in flags {
        if let Some(target) = flag.strip_prefix("-target=") {
            if !target
                .chars()
                .all(|c| c.is_alphanumeric() || "._-[]\"".contains(c))
            {
                return Err(format!("Invalid target resource address: {}", target));
            }
        }
        if let Some(addr) = flag.strip_prefix("-replace=") {
            if !addr
                .chars()
                .all(|c| c.is_alphanumeric() || "._-[]\"".contains(c))
            {
                return Err(format!("Invalid replace resource address: {}", addr));
            }
        }
        if let Some(val) = flag.strip_prefix("-parallelism=") {
            match val.parse::<usize>() {
                Ok(0) => {
                    return Err("Parallelism must be a positive integer, got 0".to_string());
                }
                Ok(_) => {}
                Err(_) => {
                    return Err(format!("Invalid parallelism value: {}", val));
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_allowed_flags() {
        let flags = vec![
            "-destroy".to_string(),
            "-refresh=false".to_string(),
            "-target=aws_instance.foo".to_string(),
            "-replace=helm_release.istio".to_string(),
            "-parallelism=5".to_string(),
            "-refresh-only".to_string(),
            "-lock=false".to_string(),
            "-var=secret=hack".to_string(),
        ];
        let filtered = filter_allowed_flags(&flags);
        assert_eq!(
            filtered,
            vec![
                "-destroy".to_string(),
                "-refresh=false".to_string(),
                "-target=aws_instance.foo".to_string(),
                "-replace=helm_release.istio".to_string(),
                "-parallelism=5".to_string(),
                "-refresh-only".to_string(),
                "-lock=false".to_string(),
            ]
        );
    }

    #[test]
    fn test_validate_flags_valid() {
        let flags = vec![
            "-destroy".to_string(),
            "-refresh=false".to_string(),
            "-target=module.foo.aws_instance.bar".to_string(),
            "-replace=helm_release.istio".to_string(),
            "-parallelism=10".to_string(),
        ];
        assert!(validate_flags(&flags).is_ok());
    }

    #[test]
    fn test_validate_flags_rejects_unknown() {
        let flags = vec!["-var=foo=bar".to_string()];
        let result = validate_flags(&flags);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Unrecognized terraform flags"));
    }

    #[test]
    fn test_validate_flags_rejects_bad_target() {
        let flags = vec!["-target=foo;rm -rf /".to_string()];
        let result = validate_flags(&flags);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Invalid target resource address"));
    }

    #[test]
    fn test_validate_flags_rejects_zero_parallelism() {
        let flags = vec!["-parallelism=0".to_string()];
        let result = validate_flags(&flags);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Parallelism must be a positive integer"));
    }

    #[test]
    fn test_validate_flags_rejects_bad_parallelism() {
        let flags = vec!["-parallelism=abc".to_string()];
        let result = validate_flags(&flags);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid parallelism value"));
    }

    #[test]
    fn test_validate_flags_rejects_bad_replace() {
        let flags = vec!["-replace=foo;rm -rf /".to_string()];
        let result = validate_flags(&flags);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Invalid replace resource address"));
    }
}
