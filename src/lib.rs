//! binone server core: storage, domain types, progression rules, service
//! layer, scheduler, and external boundaries. Entry points (GraphQL, MCP, key
//! issuance) live in a separate crate/module and wrap [`service::Service`].

pub mod api;
pub mod boundary;
pub mod config;
pub mod content;
pub mod error;
pub mod frontmatter;
pub mod keys;
pub mod logging;
pub mod model;
pub mod openspec;
pub mod progression;
pub mod scheduler;
pub mod service;
pub mod store;

pub use config::{Config, DEFAULT_PORT};
pub use error::{CoreError, ErrorKind, ExternalService, Result, UnavailableReason};
