//! The integration tests, built as one binary: one link instead of one per
//! file. Each `tests/*.rs` file is a module.
//!
//! Upstream: none

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code; a panic is a test failure"
)]
#![allow(
    clippy::significant_drop_tightening,
    reason = "a test keeps the database of a server until its end"
)]
#![allow(clippy::approx_constant, reason = "the values of upstream")]
#![allow(non_snake_case, reason = "the test names of upstream")]
#![cfg(feature = "pdo_sqlite")]

mod scenario_support;
mod support;

mod cached_client_test;
mod client_order_test;
mod client_query_test;
mod client_test;
mod delete_cascade_test;
#[cfg(feature = "console")]
mod init_doctrine_dbal_command_test;
mod prefetch_test;
mod qom_walker_test;
mod repository_factory_doctrine_dbal_test;
mod scenarios_test;
mod xml_props_remover_test;
mod xml_to_props_parser_test;
