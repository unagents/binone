//! openspec-mcp as a dependency of binone: a pinned build run as a child process,
//! reached through an rmcp (Streamable HTTP) client. See the crate README.

pub mod child;
pub mod config;
pub mod error;
pub mod service;
pub mod unsupported;

pub use config::{Launch, OpenspecConfig, PINNED_COMMIT, PINNED_NODE_MIN};
pub use error::{OpenspecError, UnavailableReason};
pub use service::{OpenspecService, ServiceStatus, ToolOutput};
pub use unsupported::{Operation, UNSUPPORTED_OPERATIONS};
