//! `pu mcp`, the real program over its pipes (MCP-3, MCP-4, MCP-13).

mod client;
mod protocol;
mod schema;
#[cfg(unix)]
mod tools;
