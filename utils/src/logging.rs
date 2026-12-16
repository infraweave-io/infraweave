use std::env;

use chrono::Local;
use log::LevelFilter;
use serde_json::json;

pub fn setup_logging(verbose: bool) -> Result<(), fern::InitError> {
    let base_config = fern::Dispatch::new();

    let level = if verbose {
        LevelFilter::Debug
    } else {
        match env::var("LOG_LEVEL").as_deref() {
            Ok("info") => LevelFilter::Info,
            Ok("debug") => LevelFilter::Debug,
            Ok("warn") => LevelFilter::Warn,
            Ok("error") => LevelFilter::Error,
            _ => LevelFilter::Warn,
        }
    };

    let stderr_config = if verbose {
        // Verbose mode: JSON output for structured logging
        fern::Dispatch::new()
            .format(|out, message, record| {
                let log_entry = json!({
                    "timestamp": Local::now().to_rfc3339(),
                    "level": record.level().to_string(),
                    "target": record.target(),
                    "message": message.to_string(),
                });
                out.finish(format_args!("{}", log_entry))
            })
            .level(level)
            .chain(std::io::stderr())
    } else {
        // Normal mode: human-readable output with AWS SDK suppression
        fern::Dispatch::new()
            .format(|out, message, record| {
                out.finish(format_args!(
                    "{}[{}] {}: {}",
                    Local::now().format("[%Y-%m-%d][%H:%M:%S]"),
                    record.target(),
                    record.level(),
                    message
                ))
            })
            .level(level)
            // Suppress verbose AWS SDK credential loading warnings in normal mode
            .level_for("aws_config::profile::credentials", LevelFilter::Error)
            .level_for("aws_config::meta::credentials", LevelFilter::Error)
            .level_for("aws_config", LevelFilter::Error)
            .chain(std::io::stderr())
    };

    // let file_config = fern::Dispatch::new()
    //     .format(|out, message, record| {
    //         out.finish(format_args!(
    //             "{}[{}] {}: {}",
    //             Local::now().format("[%Y-%m-%d][%H:%M:%S]"),
    //             record.target(),
    //             record.level(),
    //             message
    //         ))
    //     })
    //     .level(LevelFilter::Info)
    //     .chain(fern::log_file("output.log")?);

    base_config
        .chain(stderr_config)
        // .chain(file_config)
        .apply()?;

    Ok(())
}
