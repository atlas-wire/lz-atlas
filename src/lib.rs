#![deny(unsafe_code)]
mod bind;
pub mod client;
pub mod hash;
pub mod json;
#[allow(unsafe_code)]
mod native;
pub mod onboarding;
pub mod rebates;
pub mod session;
pub mod store;
pub mod wire;
pub use client::{Client, Network, Order};
pub use native::Key;
pub type Result<T> = std::result::Result<T, String>;
pub mod agent;
#[cfg(test)]
#[allow(unsafe_code)]
#[path = "../tests/local/allocations.rs"]
mod allocations;
pub mod operator;
#[cfg(test)]
#[path = "../tests/local/venue.rs"]
mod scenarios;
