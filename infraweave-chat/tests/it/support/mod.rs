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
