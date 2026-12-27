//! `pu mcp`, the real program over its pipes (MCP-2, MCP-3, MCP-4, MCP-13).

mod change;
mod client;
#[cfg(unix)]
mod faults;
mod given;
mod own;
mod protocol;
mod schema;
mod tools;
