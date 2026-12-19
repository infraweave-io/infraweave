use std::sync::OnceLock;

pub static PROJECT_ID: OnceLock<String> = OnceLock::new();
pub static REGION: OnceLock<String> = OnceLock::new();
