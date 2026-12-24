//! The tables with the references between nodes.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::ops::to_int;
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_phpcr_phpcr::{
    ExceptionClass, PropertyType, ReferentialIntegrityException, RepositoryException,
};

use super::Parent;
use crate::database::{INTEGERS, number, types};
use crate::support::{array, column, column_text, is_dbal_exception, text};

const REFERENCES: &str = "phpcr_nodes_references";
const WEAK_REFERENCES: &str = "phpcr_nodes_weakreferences";

/// The references of nodes, by the id of the node.
pub type References = IndexMap<i64, NodeReferences>;

/// The paths of deleted nodes by id.
pub type DeletedNodes = IndexMap<i64, String>;

/// The references of one node.
#[derive(Debug, Clone, Default)]
pub struct NodeReferences {
    pub path: String,
    pub properties: PropertyReferences,
}

/// The references of each property.
pub type PropertyReferences = IndexMap<String, Targets>;

/// What one property refers to.
#[derive(Debug, Clone)]
pub struct Targets {
    /// `REFERENCE` or `WEAKREFERENCE`.
    pub r#type: i64,
    /// The identifiers of the target nodes.
    pub values: Vec<String>,
}

/// The table for a type of references.
const fn table(r#type: i64) -> &'static str {
    if r#type == PropertyType::REFERENCE {
        REFERENCES
    } else {
        WEAK_REFERENCES
    }
}

/// `catch (DBALException $e) { throw new RepositoryException($message, $e->getCode(), $e); }`.
pub fn unexpected(message: impl Into<String>) -> impl FnOnce(Thrown) -> Thrown {
    let message = message.into();
    move |error| {
        if is_dbal_exception(&error) {
            RepositoryException::thrown_from(message, error.code, Some(error))
        } else {
            error
        }
    }
}

impl Parent<'_> {
    /// Runs a statement with the ids for its `IN (?)`.
    fn execute_chunked_update(self, query: &str, ids: &[i64]) -> Result<(), Thrown> {
        let database = self.database()?;
        for chunk in database.chunks(ids)? {
            let params = PhpArray::list([id_list(chunk)]);
            database.execute_query_with(query, &params, &types([INTEGERS]))?;
        }
        Ok(())
    }

    fn delete_references(
        self,
        tables: &[&str],
        column: &str,
        ids: &[i64],
        message: &str,
    ) -> Result<(), Thrown> {
        for table in tables {
            let query = format!("DELETE FROM {table} WHERE {column} IN (?)");
            self.execute_chunked_update(&query, ids)
                .map_err(unexpected(message))?;
        }
        Ok(())
    }

    /// Saves the references, and makes sure that no reference has a deleted
    /// node as its target.
    pub(super) fn sync_references(self, references: &References) -> Result<(), Thrown> {
        let to_delete = self.state().references_to_delete.clone();
        if !references.is_empty() {
            self.update_references(references, &to_delete)?;
        }
        if to_delete.is_empty() {
            return Ok(());
        }

        let message = "Unexpected exception while cleaning up deleted nodes";
        let ids: Vec<_> = to_delete.keys().copied().collect();
        self.delete_references(&[REFERENCES], "source_id", &ids, message)?;
        // Only the references to deleted nodes from nodes that stay are left.
        let query = "SELECT DISTINCT r.target_id
            FROM phpcr_nodes_references r
                LEFT OUTER JOIN phpcr_nodes n ON r.target_id = n.id
            WHERE r.target_id IN (?)";
        let database = self.database()?;
        let mut missing_targets = Vec::new();
        for chunk in database.chunks(&ids)? {
            let params = PhpArray::list([id_list(chunk)]);
            let rows = database.rows_with(query, &params, &types([INTEGERS]))?;
            missing_targets.extend(
                rows.iter()
                    .filter_map(|row| row.values().next())
                    .map(to_int),
            );
        }
        if !missing_targets.is_empty() {
            let paths: Vec<_> = missing_targets
                .iter()
                .filter_map(|id| to_delete.get(id))
                .map(String::as_str)
                .collect();
            return Err(ReferentialIntegrityException::thrown(format!(
                "Cannot delete '{}': A reference points to this node or a subnode",
                paths.join("', '")
            )));
        }
        self.delete_references(&[REFERENCES, WEAK_REFERENCES], "target_id", &ids, message)
    }

    fn update_references(
        self,
        references: &References,
        to_delete: &DeletedNodes,
    ) -> Result<(), Thrown> {
        let to_update: Vec<_> = references
            .keys()
            .copied()
            .filter(|id| !to_delete.contains_key(id))
            .collect();
        self.delete_references(
            &[REFERENCES, WEAK_REFERENCES],
            "source_id",
            &to_update,
            "Unexpected exception while cleaning up after saving",
        )?;

        // A property can have the same target two times. The table has it
        // only one time.
        let mut updates = IndexMap::new();
        for id in to_update {
            let node = &references[&id];
            for (name, targets) in &node.properties {
                for value in &targets.values {
                    if let Some(target) = self.system_id(value, None)? {
                        updates.insert((target, id, name), targets.r#type);
                    } else if targets.r#type == PropertyType::REFERENCE {
                        return Err(ReferentialIntegrityException::thrown(format!(
                            "Trying to store reference to non-existant node with path \"{value}\" \
                             in node \"{}\" \"{name}\"",
                            node.path
                        )));
                    }
                }
            }
        }
        let database = self.database()?;
        for ((target, source, name), r#type) in updates {
            database.insert(
                table(r#type),
                &array([
                    ("source_id", Value::Int(source)),
                    ("source_property_name", Value::from(name.as_str())),
                    ("target_id", Value::Int(target)),
                ]),
            )?;
        }
        Ok(())
    }

    /// Deletes the references that properties of the node have.
    pub(super) fn delete_property_references(
        self,
        id: i64,
        r#type: i64,
        names: &[String],
    ) -> Result<(), Thrown> {
        let query = format!(
            "DELETE FROM {} WHERE source_id = ? AND source_property_name = ?",
            table(r#type)
        );
        for name in names {
            let params = PhpArray::list([Value::Int(id), Value::from(name.as_str())]);
            self.database()?
                .execute_query(&query, &params)
                .map_err(unexpected(
                    "Unexpected exception while cleaning up deleted nodes",
                ))?;
        }
        Ok(())
    }

    pub fn get_references(self, path: &str, name: Option<&str>) -> Result<Vec<String>, Thrown> {
        self.node_references(path, name, REFERENCES)
    }

    pub fn get_weak_references(
        self,
        path: &str,
        name: Option<&str>,
    ) -> Result<Vec<String>, Thrown> {
        self.node_references(path, name, WEAK_REFERENCES)
    }

    fn node_references(
        self,
        path: &str,
        name: Option<&str>,
        table: &str,
    ) -> Result<Vec<String>, Thrown> {
        let Some(target) = self.system_id(path, None)? else {
            return Ok(Vec::new());
        };
        let mut query = format!(
            "SELECT CONCAT(n.path, '/', r.source_property_name) FROM phpcr_nodes n
               INNER JOIN {table} r ON n.id = r.source_id
               WHERE r.target_id = ?"
        );
        if name.is_some() {
            query.push_str(" AND source_property_name = ?");
        }
        let params = [Some(Value::Int(target)), name.map(Value::from)];
        let params = PhpArray::list(params.into_iter().flatten());
        self.database()?.fetch_texts(&query, &params)
    }

    /// Remembers the nodes that the statement deletes.
    pub(super) fn remember_deleted_nodes(self, rows: &[PhpArray]) {
        let mut state = self.state();
        for row in rows {
            let path = column_text(row, "path");
            state
                .references_to_delete
                .entry(number(row, "id"))
                .or_insert(path);
        }
    }
}

fn id_list(ids: &[i64]) -> Value {
    Value::Array(PhpArray::list(ids.iter().copied().map(Value::Int)))
}

/// The id as in a message or a list in SQL.
pub fn id_text(row: &PhpArray) -> String {
    text(column(row, "id"))
}
