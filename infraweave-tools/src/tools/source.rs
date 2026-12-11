use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Write;

use super::archive_diff::{extract_zip_text_files, ZipFileContent};
use super::common::{head_and_tail, opt_str, track};
use super::modules::download_module_zip;
use super::stacks::download_stack_zip;
use crate::{Tool, ToolContext, ToolDef};

const MAX_FILE_CHARS: usize = 40_000;
const MAX_MATCHES: usize = 100;
const MAX_LINE_CHARS: usize = 300;

pub struct ReadModuleFile;

#[async_trait]
impl Tool for ReadModuleFile {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "read_module_file",
            description: "Read the source of one published module or stack version. With `path`, \
                returns that file; with `search`, returns every line containing the text, as \
                file:line; with neither, lists the files. Use this to check what a version \
                actually does, e.g. a variable's default or how a resource is configured. Use \
                `diff_module_versions` instead to see what changed between versions.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "description": "`module` (default) or `stack`." },
                    "name": { "type": "string", "description": "Module or stack name." },
                    "track": { "type": "string", "description": "Release track. Falls back to session default." },
                    "version": { "type": "string", "description": "Exact version, e.g. from describe_module." },
                    "path": { "type": "string", "description": "Optional: a file path from the file list." },
                    "search": { "type": "string", "description": "Optional: case-insensitive text to find in every file." }
                },
                "required": ["name", "version"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let name = opt_str(&args, "name").context("`name` is required")?;
        let version = opt_str(&args, "version").context("`version` is required")?;
        let track = track(&args, ctx)?;
        let kind = opt_str(&args, "kind").unwrap_or("module");
        let zip = match kind {
            "module" => download_module_zip(ctx, &track, name, version).await?,
            "stack" => download_stack_zip(ctx, &track, name, version).await?,
            other => {
                return Err(anyhow!(
                    "invalid `kind` `{other}`. Use `module` or `stack`."
                ))
            }
        };
        let files = extract_zip_text_files(&zip)
            .with_context(|| format!("could not read `{name}` {version} zip"))?;
        let header = format!("{kind} `{name}` v{version} (track: {track})");
        render(
            &header,
            &files,
            opt_str(&args, "path"),
            opt_str(&args, "search"),
        )
    }
}

fn render(
    header: &str,
    files: &BTreeMap<String, ZipFileContent>,
    path: Option<&str>,
    search: Option<&str>,
) -> Result<String> {
    if let Some(path) = path {
        let path = path.trim_start_matches("./");
        return match files.get(path) {
            Some(ZipFileContent::Text(text)) => {
                let (body, cut) = head_and_tail(text, MAX_FILE_CHARS, 0);
                let mut out = format!("## `{path}` in {header}\n\n```\n{body}\n```\n");
                if cut {
                    out.push_str("\n_File truncated; use `search` to find a specific part._\n");
                }
                Ok(out)
            }
            Some(other) => Ok(format!(
                "`{path}` in {header} is {}; its content cannot be shown.",
                describe(other)
            )),
            None => Err(anyhow!(
                "no file `{path}` in {header}. Call without `path` to list the files."
            )),
        };
    }

    if let Some(needle) = search {
        let needle_lower = needle.to_lowercase();
        let mut out = format!("## Lines containing `{needle}` in {header}\n\n");
        let mut matches = 0;
        for (path, content) in files {
            let ZipFileContent::Text(text) = content else {
                continue;
            };
            for (i, line) in text.lines().enumerate() {
                if !line.to_lowercase().contains(&needle_lower) {
                    continue;
                }
                matches += 1;
                if matches <= MAX_MATCHES {
                    let line: String = line.trim().chars().take(MAX_LINE_CHARS).collect();
                    let _ = writeln!(out, "- `{path}:{}`: `{line}`", i + 1);
                }
            }
        }
        if matches == 0 {
            out.push_str("No matches.\n");
        } else if matches > MAX_MATCHES {
            let _ = writeln!(
                    out,
                    "\n_Showing the first {MAX_MATCHES} of {matches} matches; search for something more specific._"
                );
        }
        return Ok(out);
    }

    let mut out = format!("## Files in {header}\n\n");
    for (path, content) in files {
        let _ = writeln!(out, "- `{path}` ({})", describe(content));
    }
    Ok(out)
}

fn describe(content: &ZipFileContent) -> String {
    match content {
        ZipFileContent::Text(t) => format!("{} lines", t.lines().count()),
        ZipFileContent::Binary { bytes } => format!("binary, {bytes} bytes"),
        ZipFileContent::TooLarge { bytes } => format!("too large to read, {bytes} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::{render, ZipFileContent};
    use std::collections::BTreeMap;

    fn files() -> BTreeMap<String, ZipFileContent> {
        BTreeMap::from([
            (
                "variables.tf".to_string(),
                ZipFileContent::Text(
                    "variable \"bucket_acl\" {\n  default = \"public-read\"\n}\n".to_string(),
                ),
            ),
            (
                "main.tf".to_string(),
                ZipFileContent::Text(
                    "resource \"aws_s3_bucket_acl\" \"this\" {\n  acl = var.bucket_acl\n}\n"
                        .to_string(),
                ),
            ),
            ("logo.png".to_string(), ZipFileContent::Binary { bytes: 12 }),
        ])
    }

    #[test]
    fn lists_the_files_without_path_or_search() {
        let out = render("module `s3bucket` v1", &files(), None, None).unwrap();
        assert!(out.contains("`main.tf` (3 lines)"), "{out}");
        assert!(out.contains("`logo.png` (binary, 12 bytes)"), "{out}");
    }

    #[test]
    fn returns_one_file() {
        let out = render(
            "module `s3bucket` v1",
            &files(),
            Some("./variables.tf"),
            None,
        )
        .unwrap();
        assert!(out.contains("default = \"public-read\""), "{out}");
        assert!(!out.contains("aws_s3_bucket_acl"), "{out}");
    }

    #[test]
    fn a_missing_file_is_an_error_that_says_how_to_list() {
        let err = render("module `s3bucket` v1", &files(), Some("nope.tf"), None).unwrap_err();
        assert!(err.to_string().contains("without `path`"), "{err}");
    }

    #[test]
    fn search_finds_lines_case_insensitively_with_file_and_line() {
        let out = render("module `s3bucket` v1", &files(), None, Some("BUCKET_ACL")).unwrap();
        assert!(out.contains("`main.tf:2`"), "{out}");
        assert!(out.contains("`variables.tf:1`"), "{out}");
        assert!(!out.contains("logo.png"), "{out}");
    }
}
