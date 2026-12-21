use self_update::{backends::github, Releases};

fn get_target_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => match std::env::consts::ARCH {
            "x86_64" => "linux-amd64",
            "aarch64" => "linux-arm64",
            _ => panic!("Unsupported architecture"),
        },
        "macos" => match std::env::consts::ARCH {
            "x86_64" => panic!("Intel macOS builds are no longer published"),
            "aarch64" => "macos-arm64",
            _ => panic!("Unsupported architecture"),
        },
        "windows" => match std::env::consts::ARCH {
            "x86_64" => "windows-amd64",
            _ => panic!("Unsupported architecture"),
        },
        _ => panic!("Unsupported operating system"),
    }
}

fn get_current_version() -> semver::Version {
    let version_str = env!("APP_VERSION");
    // Strip the 'v' prefix if present
    let version_str = version_str.strip_prefix('v').unwrap_or(version_str);
    semver::Version::parse(version_str).unwrap_or_else(|e| {
        eprintln!("Failed to parse current version '{}': {}", version_str, e);
        std::process::exit(1);
    })
}

fn get_latest_version(releases: &Releases, include_prerelease: bool) -> Option<semver::Version> {
    releases
        .into_iter()
        .filter_map(|release| {
            // Strip the 'v' prefix if present
            let version_str = release.version();
            let version_str = version_str.strip_prefix('v').unwrap_or(version_str);
            let version = semver::Version::parse(version_str).ok()?;

            if include_prerelease {
                // Include all versions (stable and pre-releases)
                Some(version)
            } else {
                // Only include stable versions (no pre-releases)
                if version.pre.is_empty() {
                    Some(version)
                } else {
                    None
                }
            }
        })
        .max()
}

fn needs_upgrade(current: &semver::Version, latest: &semver::Version) -> bool {
    latest > current
}

/// Configures the download and replacement of the running binary.
///
/// With the `checksums` feature, the download is checked against the SHA-256
/// digest that GitHub publishes for the file before anything is replaced.
fn update_builder(
    current_version: &semver::Version,
    new_version: &semver::Version,
) -> github::UpdateBuilder {
    let target_name = get_target_name();
    let mut builder = github::Update::configure();
    builder
        .repo_owner("infraweave-io")
        .repo_name("infraweave")
        .bin_name(if cfg!(windows) { "cli.exe" } else { "cli" })
        .target(target_name)
        .bin_path_in_archive(format!("cli-{}-v{}", target_name, new_version))
        .release_tag(format!("v{}", new_version))
        .show_download_progress(true)
        .current_version(current_version.to_string())
        .no_confirm(true);
    builder
}

pub async fn handle_upgrade(check_only: bool, include_prerelease: bool) {
    let current_version = get_current_version();
    println!("Current version: {}", current_version);

    // self_update is blocking and creates its own runtime, so we need to spawn it in a blocking task
    let result = tokio::task::spawn_blocking(|| {
        github::ReleaseList::configure()
            .repo_owner("infraweave-io")
            .repo_name("infraweave")
            .build()
            .unwrap()
            .fetch()
    })
    .await;

    let releases = match result {
        Ok(Ok(releases)) => releases,
        Ok(Err(e)) => {
            println!("error: {}", e);
            std::process::exit(1);
        }
        Err(e) => {
            println!("error spawning task: {}", e);
            std::process::exit(1);
        }
    };

    let latest_version = match get_latest_version(&releases, include_prerelease) {
        Some(version) => version,
        None => {
            let release_type = if include_prerelease {
                "releases"
            } else {
                "stable releases"
            };
            println!("No {} found", release_type);
            std::process::exit(1);
        }
    };
    let version_type = if include_prerelease && !latest_version.pre.is_empty() {
        "Latest version (including pre-release)"
    } else {
        "Latest stable version"
    };
    println!("{}: {}", version_type, latest_version);

    if needs_upgrade(&current_version, &latest_version) {
        println!(
            "An upgrade is available: {} -> {}",
            current_version, latest_version
        );

        if check_only {
            println!("Run 'infraweave upgrade' without --check to install the update.");
        } else {
            println!("Downloading and installing version {}...", latest_version);

            let status = tokio::task::spawn_blocking(move || {
                update_builder(&current_version, &latest_version)
                    .build()
                    .and_then(|updater| updater.update())
            })
            .await;

            match status {
                Ok(Ok(status)) => {
                    println!("✓ Successfully upgraded to version {}", status.version());
                    println!("Please restart the CLI to use the new version.");
                }
                Ok(Err(e)) => {
                    eprintln!("Failed to upgrade: {}", e);
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("Error during upgrade: {}", e);
                    std::process::exit(1);
                }
            }
        }
    } else {
        println!("You are already on the latest version!");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        path::Path,
    };

    const NEW_BINARY: &[u8] = b"new binary";
    const NEW_BINARY_SHA256: &str =
        "2f17c9ffb972a6c5da72c2b3df01f7e2ccf52dad2c0059dac631232a15126d2e";

    /// Serves one release, v1.1.0, the way the GitHub API does.
    fn serve_release(digest: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let release = serde_json::json!({
            "tag_name": "v1.1.0",
            "name": "v1.1.0",
            "created_at": "2026-01-01T00:00:00Z",
            "assets": [{
                "name": format!("cli-{}", get_target_name()),
                "url": format!("{url}/asset"),
                "digest": format!("sha256:{digest}"),
            }],
        })
        .to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while !lines.next().unwrap().unwrap().is_empty() {}
                let body = if request.starts_with("GET /asset ") {
                    NEW_BINARY
                } else {
                    assert!(request.contains("/releases/tags/v1.1.0 "), "{request}");
                    release.as_bytes()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        url
    }

    fn upgrade(installed: &Path, digest: &str) -> self_update::errors::Result<()> {
        let version = |v| semver::Version::parse(v).unwrap();
        update_builder(&version("1.0.0"), &version("1.1.0"))
            .api_base_url(serve_release(digest))
            .bin_install_path(installed)
            .show_download_progress(false)
            .build()?
            .update()
            .map(|_| ())
    }

    #[test]
    fn upgrade_replaces_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("cli");
        std::fs::write(&installed, "old binary").unwrap();

        upgrade(&installed, NEW_BINARY_SHA256).unwrap();

        assert_eq!(std::fs::read(&installed).unwrap(), NEW_BINARY);
    }

    #[test]
    fn upgrade_rejects_a_download_with_the_wrong_digest() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("cli");
        std::fs::write(&installed, "old binary").unwrap();

        let error = upgrade(&installed, &"0".repeat(64)).unwrap_err();

        assert!(
            matches!(error, self_update::errors::Error::ChecksumMismatch { .. }),
            "{error}"
        );
        assert_eq!(std::fs::read(&installed).unwrap(), b"old binary");
    }
}
