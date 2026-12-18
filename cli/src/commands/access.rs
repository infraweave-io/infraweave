//! `infraweave access`: the caller's identity and usable scopes per project.

use comfy_table::Cell;
use http_client::CallerAccess;
use log::error;

use super::exit_on_err;
use crate::table::{format_table_with_title, new_cli_table};

pub async fn handle_show(json: bool) {
    let access = exit_on_err(http_client::http_get_auth_access().await);
    if json {
        match serde_json::to_string_pretty(&access) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize access to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }
    print!("{}", render_access(&access));
}

/// `iw/plan` -> `plan`: the prefix is the same for every entry.
fn short(scopes: &[String]) -> String {
    if scopes.is_empty() {
        return "-".to_string();
    }
    scopes
        .iter()
        .map(|s| {
            s.strip_prefix(http_client::tokens::IW_SCOPE_PREFIX)
                .unwrap_or(s)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_access(access: &CallerAccess) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "User:   {} ({})\n",
        access.username, access.caller
    ));
    out.push_str(&format!("Access: {}\n\n", access.project_access));

    if access.projects.is_empty() {
        out.push_str("No project access.\n");
        return out;
    }

    let mut table = new_cli_table();
    table.set_header(vec![
        Cell::new("Project"),
        Cell::new("Can use now"),
        Cell::new("Allowed, not in your token"),
    ]);
    for (project, scopes) in &access.projects {
        table.add_row(vec![
            Cell::new(project),
            Cell::new(short(&scopes.scopes)),
            Cell::new(short(&scopes.not_in_token)),
        ]);
    }
    out.push_str(&format_table_with_title(&table, "Projects"));
    out.push('\n');
    if access.projects.values().any(|p| !p.not_in_token.is_empty()) {
        out.push_str(
            "Scopes in the last column are allowed in that project, but your token was \
             issued without them; sign in again with them to use them.\n",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::access::ProjectScopes;

    fn scopes(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn sample() -> CallerAccess {
        CallerAccess {
            username: "IDP_alice@example.com".into(),
            caller: "human".into(),
            project_access: "entitlements".into(),
            token_scopes: scopes(&["iw/plan", "iw/read", "openid"]),
            projects: [
                (
                    "222222222222".to_string(),
                    ProjectScopes {
                        scopes: scopes(&["iw/plan", "iw/read"]),
                        not_in_token: scopes(&["iw/apply", "iw/destroy"]),
                    },
                ),
                (
                    "111111111111".to_string(),
                    ProjectScopes {
                        scopes: scopes(&["iw/read"]),
                        not_in_token: vec![],
                    },
                ),
            ]
            .into_iter()
            .collect(),
            entitlements_updated_at: Some(1_795_180_900),
            entitlements_expires_at: Some(1_795_270_900),
        }
    }

    #[test]
    fn render_access_lists_user_and_scopes_per_project() {
        let out = render_access(&sample());
        assert!(out.contains("IDP_alice@example.com (human)"), "{out}");
        assert!(out.contains("Access: entitlements"), "{out}");
        assert!(out.contains("222222222222"), "{out}");
        assert!(out.contains("plan, read"), "{out}");
        assert!(out.contains("apply, destroy"), "{out}");
        assert!(!out.contains("iw/"), "{out}");
        assert!(out.contains("sign in again"), "{out}");
    }

    #[test]
    fn render_access_handles_no_projects_and_nothing_missing() {
        let mut access = sample();
        access.projects.clear();
        assert!(render_access(&access).ends_with("No project access.\n"));

        let mut access = sample();
        for p in access.projects.values_mut() {
            p.not_in_token.clear();
        }
        let out = render_access(&access);
        assert!(!out.contains("sign in again"), "{out}");
    }
}
