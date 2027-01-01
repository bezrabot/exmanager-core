//! The one MCP server of ExManager: few tools over HTTP on localhost, and
//! every answer passes `may_see`.

pub mod book;
pub mod callers;
pub mod files;
mod herder;
mod matter_graph;
pub mod meeting;
pub mod messages;
mod oauth;
pub mod server;
pub mod views;
pub mod voice;
