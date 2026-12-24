//! Removes properties from the XML of the database.
//!
//! Upstream: none

#[expect(
    clippy::module_inception,
    reason = "the file has the name of the PHP file"
)]
mod xml_props_remover;

pub use xml_props_remover::{RemovedProps, XmlPropsRemover};
