//! `pu mcp`, the real program over its pipes (MCP-3, MCP-4, MCP-13).

mod client;
#[cfg(unix)]
mod faults;
mod protocol;
mod schema;
mod tools;
