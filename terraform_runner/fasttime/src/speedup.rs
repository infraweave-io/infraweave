//! INFRAWEAVE_LOCAL_SPEEDUP: which providers to speed up, and by how much.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

/// INFRAWEAVE_LOCAL_SPEEDUP: its entries above 1, each the provider binary's
/// name without the version (terraform-provider-NAME) and its factor; None
/// when an entry is invalid.
pub fn parse_speedup(value: Option<&OsStr>) -> Option<Vec<(Vec<u8>, u32)>> {
    let value = value.map(OsStr::as_bytes).unwrap_or_default();
    let mut rules = Vec::new();
    for entry in value.split(|&b| b == b',').map(<[u8]>::trim_ascii) {
        if entry.is_empty() {
            continue;
        }
        let at = entry.iter().rposition(|&b| b == b'=')?;
        let (pattern, factor) = (entry[..at].trim_ascii(), parse_number(&entry[at + 1..])?);
        if pattern.is_empty() {
            return None;
        }
        if factor > 1 {
            rules.push(([b"terraform-provider-", pattern].concat(), factor));
        }
    }
    (rules.len() <= 255).then_some(rules)
}

/// A factor: a whole number from 0 to 100.
fn parse_number(v: &[u8]) -> Option<u32> {
    let v = std::str::from_utf8(v).ok()?.trim();
    v.parse().ok().filter(|f| *f <= 100)
}

/// Whether `file_name` is the provider binary `name` (terraform-provider-NAME),
/// with or without the version (_vX.Y.Z): `aws` is not `awscc`.
pub fn is_provider(file_name: &[u8], name: &[u8]) -> bool {
    file_name
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"_"))
}

#[test]
fn speedup_has_providers_with_their_own_factors() {
    let parse = |v: &str| parse_speedup(Some(OsStr::new(v)));
    let rules = |r: &[(&str, u32)]| {
        let binary = |name: &str| format!("terraform-provider-{name}").into_bytes();
        Some(r.iter().map(|(name, f)| (binary(name), *f)).collect())
    };
    assert_eq!(
        (parse_speedup(None), parse(""), parse(" , ")),
        (rules(&[]), rules(&[]), rules(&[]))
    );
    assert_eq!(
        parse("aws=10, auth0 = 5 ,"),
        rules(&[("aws", 10), ("auth0", 5)])
    );
    assert_eq!(
        parse("aws=1, auth0=0, google=100"),
        rules(&[("google", 100)])
    );
    for invalid in [
        "aws", "=10", "aws=", "aws=fast", "aws=2.5", "aws=101", "aws=-1",
    ] {
        assert_eq!(parse(invalid), None, "{invalid}");
    }
}

#[test]
fn providers_match_by_name_with_or_without_the_version() {
    let aws = b"terraform-provider-aws";
    assert!(is_provider(b"terraform-provider-aws_v6.0.0_x5", aws));
    assert!(is_provider(b"terraform-provider-aws", aws));
    assert!(!is_provider(b"terraform-provider-awscc_v1.0.0", aws));
    assert!(!is_provider(b"tofu", aws));
}
