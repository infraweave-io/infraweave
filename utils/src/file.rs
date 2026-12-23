use anyhow::{anyhow, Context};
use base64::engine::general_purpose::STANDARD as base64;
use base64::Engine;
use log::{info, warn};
use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::io::Cursor;
use std::io::Read;
use std::io::Write;
use std::io::{self};
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::ZipArchive;
use zip::ZipWriter;

const ONE_MB: u64 = 1_048_576; // 1MB in bytes
const DEFAULT_MAX_ZIP_SIZE_MB: u64 = 1;
const DOWNLOAD_MAX_ATTEMPTS: u32 = 5;

/// Maximum allowed size of a zipped directory, in MB. Configurable via the
/// `MAX_ZIP_SIZE_MB` environment variable, defaulting to 1MB.
fn max_zip_size_mb() -> u64 {
    let Ok(value) = std::env::var("MAX_ZIP_SIZE_MB") else {
        return DEFAULT_MAX_ZIP_SIZE_MB;
    };
    match value.trim().parse::<u64>() {
        Ok(mb) if mb > 0 => mb,
        _ => {
            warn!(
                "Invalid MAX_ZIP_SIZE_MB value {:?}, falling back to {}MB",
                value, DEFAULT_MAX_ZIP_SIZE_MB
            );
            DEFAULT_MAX_ZIP_SIZE_MB
        }
    }
}

pub async fn get_zip_file(directory: &Path, manifest_yaml_path: &PathBuf) -> io::Result<Vec<u8>> {
    if !manifest_yaml_path.exists() {
        println!("Manifest yaml file does not exist in the specified directory");
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Manifest yaml not found",
        ));
    }
    let mut buffer = Vec::new();

    let bypass_file_size_check =
        std::env::var("BYPASS_FILE_SIZE_CHECK").unwrap_or("false".to_string()) == "true";

    let max_size_mb = max_zip_size_mb();
    let max_size = max_size_mb * ONE_MB;

    {
        let cursor = Cursor::new(&mut buffer);
        let mut zip = zip::ZipWriter::new(cursor);

        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);

        let walker = WalkDir::new(directory)
            .into_iter()
            .filter_entry(|e| !should_be_excluded(e));

        for entry in walker {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && path != manifest_yaml_path {
                let name = path.strip_prefix(directory).unwrap().to_str().unwrap();
                zip.start_file(name, options)?;
                let file_bytes = tokio::fs::read(path).await?;
                zip.write_all(&file_bytes)?;
            }
        }
        zip.finish()?;
    }

    // Checked on the finished zip, so the reported size is the real one.
    let total_size = buffer.len() as u64;
    if !bypass_file_size_check && total_size > max_size {
        let size_mb = total_size as f64 / ONE_MB as f64;
        println!("Zipped directory exceeds the size limit, aborting.\nSize is {size_mb:.2}MB ({total_size} bytes), which is bigger than the allowed {max_size_mb}MB ({max_size} bytes).\nThis typically is a sign of unwanted files in the directory, text files should not be this large. Please remove files and retry.\n\nIf you have large files and need to publish them, you can raise the limit by setting the environment variable MAX_ZIP_SIZE_MB, or bypass this check entirely by setting the environment variable BYPASS_FILE_SIZE_CHECK to true");
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("ZIP file size of {size_mb:.2}MB is bigger than the allowed {max_size_mb}MB"),
        ));
    }

    Ok(buffer)
}

fn should_be_excluded(entry: &walkdir::DirEntry) -> bool {
    is_terraform_dir(entry)
        || entry.file_name() == ".git"
        || entry.file_name() == ".terraform-version"
        || entry.file_name() == "providers-sbom.json"
        || entry.file_name() == "terraform.tfstate"
        || entry.file_name() == "terraform.tfstate.backup"
        || entry.file_name() == "terraform.tfvars"
        || entry.file_name() == "terraform.tfvars.json"
        || entry.file_name() == "terraform.rc"
        || entry.file_name() == ".terraformrc"
        || entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.ends_with(".auto.tfvars") || s.ends_with(".auto.tfvars.json"))
}
fn is_terraform_dir(entry: &walkdir::DirEntry) -> bool {
    entry.file_type().is_dir() && entry.file_name() == ".terraform"
}

pub fn get_zip_file_from_str(file_content: &str, file_name: &str) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    {
        // Scope to close the zip writer when done
        let cursor = Cursor::new(&mut buffer);
        let mut zip = zip::ZipWriter::new(cursor);

        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);

        zip.start_file(file_name, options)?;
        zip.write_all(file_content.as_bytes())?;
        zip.finish()?;
    }

    Ok(buffer)
}

pub enum ZipInput {
    WithFolders(HashMap<String, Vec<u8>>),
    WithoutFolders(Vec<Vec<u8>>),
}

pub fn merge_zips(input: ZipInput) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buffer = Cursor::new(Vec::new());

    {
        // Scope to close the zip writer when done
        let mut zip_writer = ZipWriter::new(&mut buffer);

        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);

        match input {
            ZipInput::WithFolders(zip_files) => {
                // Iterate over each folder and corresponding zip file
                for (folder, zip_file_data) in zip_files {
                    let mut zip_archive = ZipArchive::new(Cursor::new(zip_file_data))?;

                    // Iterate over the files inside each zip
                    for i in 0..zip_archive.len() {
                        let mut file = zip_archive.by_index(i)?;
                        let file_name = file.name()?.to_string();

                        // If the folder is "./" or empty string, don't prepend anything
                        let new_file_name = if folder == "./" || folder.is_empty() {
                            file_name
                        } else {
                            format!("{}/{}", folder, file_name)
                        };

                        // Read the file contents
                        let mut file_contents = Vec::new();
                        file.read_to_end(&mut file_contents)?;

                        // Add the file to the new zip
                        zip_writer.start_file(new_file_name, options)?;
                        zip_writer.write_all(&file_contents)?;
                    }
                }
            }

            ZipInput::WithoutFolders(zip_files) => {
                // Iterate over each zip file in the Vec
                for zip_file_data in zip_files {
                    let mut zip_archive = ZipArchive::new(Cursor::new(zip_file_data))?;

                    // Iterate over the files inside each zip
                    for i in 0..zip_archive.len() {
                        let mut file = zip_archive.by_index(i)?;
                        let file_name = file.name()?.to_string();

                        // Since it's a Vec input, put everything in the root
                        let new_file_name = file_name;

                        // Read the file contents
                        let mut file_contents = Vec::new();
                        file.read_to_end(&mut file_contents)?;

                        // Add the file to the new zip
                        zip_writer.start_file(new_file_name, options)?;
                        zip_writer.write_all(&file_contents)?;
                    }
                }
            }
        }

        zip_writer.finish()?;
    }

    Ok(buffer.into_inner())
}

pub async fn download_zip(url: &str, path: &Path) -> Result<(), anyhow::Error> {
    info!("Downloading ZIP file from {url} to {}", path.display());
    let bytes = download_bytes(url).await?;

    tokio::fs::write(path, &bytes)
        .await
        .with_context(|| format!("failed writing to {}", path.display()))?;

    Ok(())
}

pub async fn download_zip_to_vec(url: &str) -> Result<Vec<u8>, anyhow::Error> {
    info!("Downloading zip file from {} to vec", url);
    Ok(download_bytes(url).await?.to_vec())
}

/// Downloads the response body from `url`, retrying transient failures (network errors,
/// timeouts, 5xx) with exponential backoff. A 404 is permanent and returned immediately.
async fn download_bytes(url: &str) -> Result<bytes::Bytes, anyhow::Error> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();

    for attempt in 1..=DOWNLOAD_MAX_ATTEMPTS {
        let err = match client.get(url).send().await {
            Ok(resp) => match resp.error_for_status() {
                // A missing object won't appear on retry, so fail fast.
                Err(e) if e.status() == Some(reqwest::StatusCode::NOT_FOUND) => {
                    return Err(anyhow::anyhow!("remote object does not exist (404)"));
                }
                Err(e) => anyhow::Error::new(e).context("server returned an error status"),
                Ok(resp) => match resp.bytes().await {
                    Ok(bytes) => return Ok(bytes),
                    Err(e) => anyhow::Error::new(e).context("failed reading body"),
                },
            },
            Err(e) => anyhow::Error::new(e).context(format!("request to {url} failed")),
        };

        if attempt == DOWNLOAD_MAX_ATTEMPTS {
            return Err(err);
        }
        let delay = Duration::from_millis(500) * 2u32.pow(attempt - 1);
        warn!(
            "Download of {url} failed (attempt {attempt}/{DOWNLOAD_MAX_ATTEMPTS}), \
             retrying in {delay:?}: {err:?}"
        );
        tokio::time::sleep(delay).await;
    }
    unreachable!("loop returns on the final attempt")
}

pub fn read_file_base64(file_path: &Path) -> Result<String, anyhow::Error> {
    let file_content = fs::read(file_path)
        .with_context(|| format!("Failed to read file at {}", file_path.display()))?;
    let base64_content = base64.encode(&file_content);
    Ok(base64_content)
}

/// Reads all .tf files in a given directory and concatenates their contents.
pub fn read_tf_directory(directory: &Path) -> io::Result<String> {
    let mut combined_contents = String::new();

    for entry in WalkDir::new(directory)
        .max_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|ext| ext == "tf"))
    {
        let content = fs::read_to_string(entry.path())?;
        combined_contents.push_str(&content);
        combined_contents.push('\n');
    }

    Ok(combined_contents)
}

/// Reads all .tf files in a in-memory zip-file and concatenates their contents.
pub fn read_tf_from_zip(zip_data: &[u8]) -> io::Result<String> {
    let cursor = Cursor::new(zip_data);
    let mut zip = ZipArchive::new(cursor).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Failed to read ZIP archive: {}", e),
        )
    })?;

    let mut combined_contents = String::new();

    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Failed to access file in ZIP: {}", e),
            )
        })?;

        let file_name = file.name()?.into_owned();

        // Skip directories
        if file.is_dir() || file_name.chars().any(|f| f == '/' || f == '\\') {
            continue;
        }

        // Check for ".tf" extension
        let path = Path::new(&file_name);
        if path.extension().and_then(|s| s.to_str()) == Some("tf") {
            let mut content = String::new();
            file.read_to_string(&mut content).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Failed to read file {}: {}", file_name, e),
                )
            })?;
            combined_contents.push_str(&content);
            combined_contents.push('\n');
        }
    }

    Ok(combined_contents)
}

pub fn get_terraform_lockfile(zip_data: &[u8]) -> Result<String, anyhow::Error> {
    get_file(zip_data, Path::new(".terraform.lock.hcl"))
}

pub fn get_terraform_tfvars(zip_data: &[u8]) -> Result<String, anyhow::Error> {
    get_file(zip_data, Path::new("terraform.tfvars"))
}

pub fn get_file(zip_data: &[u8], file_path: &Path) -> Result<String, anyhow::Error> {
    let cursor = Cursor::new(zip_data);
    let mut zip = ZipArchive::new(cursor)?;

    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        if let Some(path_in_zip) = file.enclosed_name() {
            if path_in_zip == file_path {
                let mut file_content = String::new();
                file.read_to_string(&mut file_content)?;
                return Ok(file_content);
            }
        }
    }
    Err(anyhow::anyhow!("No {} file found", file_path.display()))
}

pub fn store_zip_bytes(zip_data: &[u8], zip_path: &Path) -> Result<(), anyhow::Error> {
    let mut file = File::create(&zip_path)
        .with_context(|| format!("Failed to create file {}", zip_path.display()))?;
    file.write_all(zip_data)
        .with_context(|| format!("Failed to write to file {}", zip_path.display()))?;

    info!("ZIP file stored at {}", zip_path.display());
    Ok(())
}

use tempfile::TempDir;

/// Extracts the zip file at `zip_path` into `extract_path`, on the blocking
/// thread pool: decompressing and writing the files would stall the async
/// workers.
pub async fn unzip_file(zip_path: &Path, extract_path: &Path) -> Result<(), anyhow::Error> {
    let zip_path = zip_path.to_path_buf();
    let extract_path = extract_path.to_path_buf();
    tokio::task::spawn_blocking(move || unzip_to(File::open(zip_path)?, &extract_path))
        .await
        .context("Unzip task failed")?
}

pub fn unzip_vec_to(zip_data: &[u8], target: &Path) -> Result<(), anyhow::Error> {
    unzip_to(Cursor::new(zip_data), target)
}

pub fn unzip_to(reader: impl Read + io::Seek, target: &Path) -> Result<(), anyhow::Error> {
    let mut archive = ZipArchive::new(reader)?;

    // extract each file/dir
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let outpath = target.join(entry.enclosed_name().expect(&format!(
            "Zip content is invalid \"{}\"",
            String::from_utf8_lossy(entry.name_raw())
        )));

        if entry.is_dir() {
            fs::create_dir_all(&outpath)?;
        } else {
            if let Some(parent) = outpath.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut outfile = File::create(&outpath)?;
            std::io::copy(&mut entry, &mut outfile)?;
        }
    }
    Ok(())
}

pub fn tempdir() -> io::Result<TempDir> {
    tempfile::tempdir()
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    if !dst.exists() {
        fs::create_dir_all(dst)?;
    }

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let dest_path = dst.join(entry.file_name());

        if path.is_dir() {
            copy_dir_recursive(&path, &dest_path)?;
        } else {
            fs::copy(&path, &dest_path)?;
        }
    }

    Ok(())
}

pub fn clean_root(src: &Path) -> Result<(), anyhow::Error> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file() {
            fs::remove_file(path).map_err(|e| anyhow!(e))?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, content) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[tokio::test]
    async fn unzip_file_extracts_nested_files() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("module.zip");
        let target = dir.path().join("out");
        write_zip(
            &zip_path,
            &[("main.tf", "root"), ("sub/dir/a.tf", "nested")],
        );

        unzip_file(&zip_path, &target).await.unwrap();

        assert_eq!(fs::read_to_string(target.join("main.tf")).unwrap(), "root");
        assert_eq!(
            fs::read_to_string(target.join("sub/dir/a.tf")).unwrap(),
            "nested"
        );
    }

    #[tokio::test]
    async fn unzip_file_missing_zip_is_an_error() {
        let dir = tempdir().unwrap();
        assert!(unzip_file(&dir.path().join("missing.zip"), dir.path())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn unzip_file_refuses_entries_outside_the_target() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        let target = dir.path().join("out");
        write_zip(&zip_path, &[("../escaped.txt", "evil")]);

        assert!(unzip_file(&zip_path, &target).await.is_err());
        assert!(!dir.path().join("escaped.txt").exists());
    }
}
