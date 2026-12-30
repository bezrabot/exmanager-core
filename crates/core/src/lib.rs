//! The rules of ExManager as pure functions: no files, network, clock or
//! randomness. Time and settings are arguments.

pub mod matters;
pub mod occasions;
pub mod people;
pub mod say;

/// Milliseconds since 1970 in UTC, always passed in.
pub type Millis = i64;
