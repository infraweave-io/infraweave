//! Shared test scaffolding for the chat eval suite.
//!
//! Declared once in `tests/it/main.rs`; test modules use `crate::support`.
//! Not every helper is used by the current scenarios - hence the allow below.
#![allow(dead_code)]

pub mod fake_llm;
pub mod fixtures;
pub mod scenario;
pub mod script;
pub mod stub_api;

use infraweave_tools::ApiClient;

/// An `ApiClient` for `endpoint`. Chooses the rustls crypto provider first, as
/// `main` does: reqwest panics when it builds a client without one.
pub fn api_client(endpoint: impl Into<String>) -> ApiClient {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    ApiClient::new(endpoint, "test-token").expect("api client builds")
}
