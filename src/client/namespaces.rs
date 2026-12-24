//! The namespaces.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_phpcr_phpcr::namespace_registry_interface::{
    NAMESPACE_EMPTY, NAMESPACE_JCR, NAMESPACE_MIX, NAMESPACE_NT, NAMESPACE_SV, NAMESPACE_XML,
    PREFIX_EMPTY, PREFIX_JCR, PREFIX_MIX, PREFIX_NT, PREFIX_SV, PREFIX_XML,
};
use php2rs_phpcr_phpcr::{ExceptionClass, NamespaceException};

use super::Parent;
use crate::support::{array, column_text};

/// The namespaces of JCR, which nobody can change.
const CORE_NAMESPACES: [(&str, &str); 6] = [
    (PREFIX_EMPTY, NAMESPACE_EMPTY),
    (PREFIX_JCR, NAMESPACE_JCR),
    (PREFIX_NT, NAMESPACE_NT),
    (PREFIX_MIX, NAMESPACE_MIX),
    (PREFIX_XML, NAMESPACE_XML),
    (PREFIX_SV, NAMESPACE_SV),
];

fn is_core(prefix: &str) -> bool {
    CORE_NAMESPACES.iter().any(|(core, _)| *core == prefix)
}

impl Parent<'_> {
    pub fn get_namespaces(self) -> Result<Vec<(String, String)>, Thrown> {
        Ok(self.namespaces()?.into_iter().collect())
    }

    /// The namespaces, from the database at the first call.
    pub(super) fn namespaces(self) -> Result<IndexMap<String, String>, Thrown> {
        if let Some(namespaces) = self.client.known_namespaces() {
            return Ok(namespaces);
        }
        let rows = self
            .database()?
            .rows("SELECT prefix, uri FROM phpcr_namespaces", &PhpArray::new())?;
        let mut namespaces: IndexMap<_, _> = rows
            .iter()
            .map(|row| (column_text(row, "prefix"), column_text(row, "uri")))
            .collect();
        for (prefix, uri) in CORE_NAMESPACES {
            namespaces
                .entry(prefix.to_owned())
                .or_insert_with(|| uri.to_owned());
        }
        self.client.set_namespaces(namespaces.clone());
        Ok(namespaces)
    }

    /// Keeps the namespaces for the end of the transaction.
    fn ensure_namespaces_backup(self) -> Result<(), Thrown> {
        let namespaces = self.namespaces()?;
        let mut state = self.state();
        if state.is_in_transaction && state.original_namespaces.is_none() {
            state.original_namespaces = Some(namespaces);
        }
        drop(state);
        Ok(())
    }

    pub fn register_namespace(self, prefix: &str, uri: &str) -> Result<(), Thrown> {
        if let Some(known) = self.client.known_namespaces()
            && let Some(known_uri) = known.get(prefix)
        {
            if known_uri == uri {
                return Ok(());
            }
            if is_core(prefix) {
                return Err(NamespaceException::thrown(format!(
                    "Cannot overwrite JCR core namespace prefix '{prefix}' to a new uri '{uri}'."
                )));
            }
        }

        self.ensure_namespaces_backup()?;
        let database = self.database()?;
        let prefix_value = ("prefix", Value::from(prefix));
        let uri_value = ("uri", Value::from(uri));
        database.delete("phpcr_namespaces", &array([prefix_value.clone()]))?;
        database.delete("phpcr_namespaces", &array([uri_value.clone()]))?;
        database.insert("phpcr_namespaces", &array([prefix_value, uri_value]))?;
        if let Some(namespaces) = &mut self.state().namespaces {
            namespaces.insert(prefix.to_owned(), uri.to_owned());
        }
        Ok(())
    }

    pub fn unregister_namespace(self, prefix: &str) -> Result<(), Thrown> {
        if is_core(prefix) {
            return Err(NamespaceException::thrown(format!(
                "Cannot unregister JCR core namespace prefix '{prefix}'."
            )));
        }
        self.ensure_namespaces_backup()?;
        let criteria = array([("prefix", Value::from(prefix))]);
        self.database()?.delete("phpcr_namespaces", &criteria)?;
        if let Some(namespaces) = &mut self.state().namespaces {
            namespaces.shift_remove(prefix);
        }
        Ok(())
    }

    /// The URI of the namespace and the local name for the end of a path.
    pub(super) fn jcr_name(self, path: &str) -> Result<(String, String), Thrown> {
        let name = path.rsplit('/').next().unwrap_or_default();
        let (alias, name) = name.split_once(':').unwrap_or(("", name));
        let namespaces = self.this.get_namespaces()?;
        let namespace = namespaces.into_iter().find(|(prefix, _)| prefix == alias);
        let Some((_, uri)) = namespace else {
            return Err(NamespaceException::thrown(format!(
                "the namespace {alias} was not registered."
            )));
        };
        Ok((uri, name.to_owned()))
    }
}
