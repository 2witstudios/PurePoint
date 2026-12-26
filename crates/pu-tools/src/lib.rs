//! What PurePoint can do for an agent or a person, without any front end:
//! the `pu` command prints what these operations return, and the MCP server
//! hands the same results to an agent.
//!
//! Nothing here reads the environment, the working directory or any
//! process-wide setting. A caller passes the machine ([`Route`]), the place
//! it stands in ([`Here`]) and who it is, because one server carries out many
//! calls at once for different projects and machines.

pub mod client;
pub mod error;
pub mod here;
pub mod locate;
pub mod machines;
pub mod mcp;
pub mod ops;
pub mod own;
mod project_root;
pub mod purepoint;
pub mod route;
pub mod tools;

pub use client::Daemon;
pub use error::Error;
pub use here::Here;
pub use route::Route;

/// Receives what an operation has to say while it works: something a person
/// should know that is not the result.
pub type Notes<'a> = &'a (dyn Fn(&str) + Send + Sync);
