//! The local development server for internal-api: the router with auth
//! bypassed (see [`policy`]) and, with `LOCAL_INFRA=1`, local emulators.
//!
//! A package of its own so the deployed internal-api binaries never link the
//! auth bypass or the container tooling.

pub mod local_setup;
pub mod policy;
pub mod provider_cache;
pub mod registry_proxy;

pub use policy::LOCAL_BYPASS;
