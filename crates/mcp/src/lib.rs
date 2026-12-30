//! The one MCP server of ExManager: few tools over HTTP on localhost, and
//! every answer passes `may_see`.

pub mod book;
pub mod callers;
mod oauth;
pub mod server;
pub mod views;
