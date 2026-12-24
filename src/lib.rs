//! Port of `jackalope/jackalope-doctrine-dbal`: the Jackalope transport that
//! keeps a content repository in a relational database. See `docs/port.md`
//! for the contract.
//!
//! Upstream: none

#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../docs/port.md")]
struct PortExample;

mod cache_values;
mod cached_client;
mod client;
#[cfg(feature = "console")]
pub mod console;
mod database;
mod logging_client;
pub mod query;
mod repository_factory_doctrine_dbal;
mod repository_schema;
mod sax;
#[cfg(feature = "pdo_sqlite")]
mod sqlite_functions;
mod support;
pub mod util;
mod xml_document;
pub mod xml_parser;
pub mod xml_props_remover;

pub use cached_client::{CachedClient, Caches, KeySanitizer};
pub use client::{Client, DbalClient, UuidGenerator};
pub use logging_client::{FullClient, LoggingClient};
pub use repository_factory_doctrine_dbal::{Parameters, RepositoryFactoryDoctrineDbal};
pub use repository_schema::{RepositorySchema, RepositorySchemaOptions};
pub use support::block_on;
