//! Reads nodes.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::ops::to_int;
use php2rs_compatibility_tools::value::stream::{Resource, temp_stream};
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_jackalope_jackalope::{RawNode, RawValue};
use php2rs_phpcr_phpcr::node_type::NodeTypeManagerInterface;
use php2rs_phpcr_phpcr::{ExceptionClass, ItemNotFoundException, OneOrMany, RepositoryException};
use php2rs_phpcr_phpcr_utils::{PathHelper, UUIDHelper};

use super::{Parent, not_implemented};
use crate::database::{STRING, STRINGS, types};
use crate::support::{Platform, array, column, column_text, text};
use crate::xml_parser::XmlToPropsParser;

/// The data of nodes by path.
type Nodes = IndexMap<String, RawNode>;

/// `LIKE` for all paths below this one.
fn below(path: &str) -> Value {
    Value::from(format!("{}/%", path.trim_end_matches('/')))
}

impl Parent<'_> {
    fn assert_valid_path(self, path: &str) -> Result<(), Thrown> {
        let prefixes = self.namespace_prefixes()?;
        PathHelper::assert_valid_absolute_path(path, false, true, &prefixes)?;
        Ok(())
    }

    pub fn get_node(self, path: &str) -> Result<RawNode, Thrown> {
        self.assert_logged_in()?;
        self.assert_valid_path(path)?;
        let workspace_name = self.workspace_name()?;
        let mut values = array([
            ("path", Value::from(path)),
            ("pathd", below(path)),
            ("workspace", Value::from(workspace_name.as_str())),
        ]);
        let fetch_depth = self.client.base().get_fetch_depth();
        let query = if fetch_depth > 0 {
            values.insert("fetchDepth", Value::Int(fetch_depth));
            "SELECT * FROM phpcr_nodes
                WHERE (path LIKE :pathd OR path = :path)
                AND workspace_name = :workspace
                AND depth <= ((SELECT depth FROM phpcr_nodes WHERE path = :path AND workspace_name = :workspace) + :fetchDepth)
                ORDER BY depth, sort_order ASC"
        } else {
            values.remove(&"pathd".into());
            "SELECT * FROM phpcr_nodes
                WHERE path = :path
                AND workspace_name = :workspace
                ORDER BY depth, sort_order ASC"
        };
        let rows = self.database()?.rows(query, &values)?;
        if rows.is_empty() {
            return Err(ItemNotFoundException::thrown(format!(
                "Item {path} not found in workspace {workspace_name}"
            )));
        }
        nest(self.nodes_data(&rows)?, path)
    }

    /// The properties of the nodes, and an empty node for each child.
    fn nodes_data(self, rows: &[PhpArray]) -> Result<Nodes, Thrown> {
        let mut nodes = Nodes::new();
        let mut paths = Vec::new();
        for row in rows {
            let path = column_text(row, "path");
            self.state()
                .node_identifiers
                .insert(path.clone(), column_text(row, "identifier"));
            let xml = column_text(row, "props");
            let converter = self.client.value_converter.clone();
            let mut node = XmlToPropsParser::new(&xml, converter, None).parse()?;
            node.set("jcr:primaryType", column(row, "type").clone());
            nodes.insert(path.clone(), node);
            paths.push(path);
        }

        let workspace_name = Value::from(self.workspace_name()?);
        let children = self.database()?.chunked_rows(
            "SELECT path, parent FROM phpcr_nodes WHERE parent IN (?) AND workspace_name = ? ORDER BY sort_order ASC",
            &paths,
            |paths| PhpArray::list([paths, workspace_name.clone()]),
            &types([STRINGS]),
        )?;
        for child in &children {
            let path = column_text(child, "path");
            let name = path.rsplit('/').next().unwrap_or_default();
            if let Some(parent) = nodes.get_mut(&column_text(child, "parent"))
                && parent.get(name).is_none()
            {
                parent.set_node(name, RawNode::new());
            }
        }

        for (path, node) in &mut nodes {
            if self.is_referenceable(node)? {
                let identifier = self.state().node_identifiers.get(path).cloned();
                node.set("jcr:uuid", identifier.map_or(Value::Null, Value::from));
            }
        }
        Ok(nodes)
    }

    fn is_referenceable(self, node: &RawNode) -> Result<bool, Thrown> {
        let mixins: Vec<_> = match node.value("jcr:mixinTypes") {
            None | Some(Value::Null) => return Ok(false),
            Some(Value::Array(mixins)) => mixins.values().map(text).collect(),
            Some(mixin) => vec![text(mixin)],
        };
        for mixin in mixins {
            let node_type = self.client.node_type_manager()?.get_node_type(&mixin)?;
            if node_type.is_node_type("mix:referenceable")? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn get_nodes(self, paths: &[String]) -> Result<Vec<(String, RawNode)>, Thrown> {
        self.assert_logged_in()?;
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        for path in paths {
            self.assert_valid_path(path)?;
        }
        let mut params = array([("workspace", Value::from(self.workspace_name()?))]);
        let fetch_depth = self.client.base().get_fetch_depth();
        if fetch_depth > 0 {
            params.insert("fetchDepth", Value::Int(fetch_depth));
        }
        let mut conditions = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            params.insert(format!("path{i}"), Value::from(path.as_str()));
            if fetch_depth > 0 {
                params.insert(format!("pathd{i}"), below(path));
                conditions.push(format!(
                    "(path LIKE :pathd{i} OR path = :path{i}) AND depth <= ((SELECT depth FROM phpcr_nodes WHERE path = :path{i} AND workspace_name = :workspace) + :fetchDepth)"
                ));
            } else {
                conditions.push(format!("path = :path{i}"));
            }
        }
        let query = format!(
            "SELECT path AS arraykey, id, path, parent, local_name, namespace, workspace_name, identifier, type, props, depth, sort_order
                FROM phpcr_nodes WHERE workspace_name = :workspace AND ({}) ORDER BY sort_order ASC",
            conditions.join(" OR ")
        );
        let rows = self.database()?.rows(&query, &params)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.nodes_data(&rows)?.into_iter().collect())
    }

    /// Whether the workspace has the path.
    pub(super) fn path_exists(self, path: &str) -> Result<bool, Thrown> {
        Ok(self.system_id(path, None)?.is_some())
    }

    /// The id of the node with this path or identifier.
    pub(super) fn system_id(
        self,
        identifier: &str,
        workspace_name: Option<&str>,
    ) -> Result<Option<i64>, Thrown> {
        let workspace_name = match workspace_name {
            Some(name) => name.to_owned(),
            None => self.workspace_name()?,
        };
        let database = self.database()?;
        let condition = if UUIDHelper::is_uuid(identifier) {
            "identifier = ?".to_owned()
        } else if database.platform()? == Platform::MySql {
            let encoding = self.client.mysql_case_sensitive_encoding()?;
            format!("path COLLATE {encoding} = ?")
        } else {
            "path = ?".to_owned()
        };
        let query = format!("SELECT id FROM phpcr_nodes WHERE {condition} AND workspace_name = ?");
        let params = PhpArray::list([Value::from(identifier), Value::from(workspace_name)]);
        let id = database.fetch_one(&query, &params)?;
        Ok(id.as_ref().map(to_int))
    }

    pub fn get_node_by_identifier(self, uuid: &str) -> Result<RawNode, Thrown> {
        self.assert_logged_in()?;
        let workspace_name = self.workspace_name()?;
        let query = "SELECT * FROM phpcr_nodes WHERE identifier = ? AND workspace_name = ?";
        let params = PhpArray::list([uuid, workspace_name.as_str()].map(Value::from));
        let mut rows = self.database()?.rows(query, &params)?;
        rows.truncate(1);
        let Some((path, mut node)) = self.nodes_data(&rows)?.shift_remove_index(0) else {
            return Err(ItemNotFoundException::thrown(format!(
                "Item {uuid} not found in workspace {workspace_name}"
            )));
        };
        node.set(":jcr:path", path);
        Ok(node)
    }

    pub fn get_nodes_by_identifier(
        self,
        identifiers: &[String],
    ) -> Result<Vec<(String, RawNode)>, Thrown> {
        self.assert_logged_in()?;
        if identifiers.is_empty() {
            return Ok(Vec::new());
        }
        let workspace_name = Value::from(self.workspace_name()?);
        let rows = self.database()?.chunked_rows(
            "SELECT id, path, parent, local_name, namespace, workspace_name, identifier, type, props, depth, sort_order
                FROM phpcr_nodes WHERE workspace_name = ? AND identifier IN (?)",
            identifiers,
            |identifiers| PhpArray::list([workspace_name.clone(), identifiers]),
            &types([STRING, STRINGS]),
        )?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        // The nodes have the order of the identifiers. A node that is not
        // referenceable does not have its identifier here.
        let mut nodes = self.nodes_data(&rows)?;
        let paths: IndexMap<_, _> = nodes
            .iter()
            .filter_map(|(path, node)| Some((text(node.value("jcr:uuid")?), path.clone())))
            .collect();
        Ok(identifiers
            .iter()
            .filter_map(|identifier| nodes.shift_remove_entry(paths.get(identifier)?))
            .collect())
    }

    pub fn get_node_path_for_identifier(
        self,
        uuid: &str,
        workspace: Option<&str>,
    ) -> Result<String, Thrown> {
        if workspace.is_some() {
            return not_implemented("Specifying the workspace is not yet supported.");
        }
        self.assert_logged_in()?;
        let query = "SELECT path FROM phpcr_nodes WHERE identifier = ? AND workspace_name = ?";
        let params = PhpArray::list([Value::from(uuid), Value::from(self.workspace_name()?)]);
        let path = self.database()?.fetch_one(query, &params)?;
        path.as_ref()
            .map(text)
            .ok_or_else(|| ItemNotFoundException::thrown(format!("no item found with uuid {uuid}")))
    }

    pub fn get_binary_stream(self, path: &str) -> Result<OneOrMany<Resource>, Thrown> {
        self.assert_logged_in()?;
        let node_path = PathHelper::get_parent_path(path)?;
        let id = self.system_id(&node_path, None)?;
        let name = PathHelper::get_node_name(path)?;
        let rows = self.database()?.rows(
            "SELECT data, idx FROM phpcr_binarydata WHERE node_id = ? AND property_name = ? AND workspace_name = ?",
            &PhpArray::list([
                id.map_or(Value::Bool(false), Value::Int),
                Value::from(name.as_str()),
                Value::from(self.workspace_name()?),
            ]),
        )?;
        if rows.is_empty() {
            return Err(RepositoryException::thrown(
                "No binary data found in stream",
            ));
        }
        let mut streams: Vec<_> = rows
            .iter()
            .map(|row| match column(row, "data") {
                Value::Resource(stream) => stream.clone(),
                Value::String(data) => temp_stream(data.as_bytes()),
                data => temp_stream(text(data).as_bytes()),
            })
            .collect();
        if streams.len() == 1 {
            // Only the node tells whether the property has many values.
            let node = self.this.get_node(&node_path)?;
            if !matches!(node.value(&format!(":{name}")), Some(Value::Array(_))) {
                return Ok(OneOrMany::One(streams.swap_remove(0)));
            }
        }
        Ok(OneOrMany::Many(streams))
    }
}

/// Puts the nodes into the first one. The deepest nodes are the last ones.
fn nest(mut nodes: Nodes, path: &str) -> Result<RawNode, Thrown> {
    for nested in nodes.keys().skip(1) {
        PathHelper::relativize_path(nested, path, true)?;
    }
    while nodes.len() > 1 {
        let Some((nested_path, nested)) = nodes.pop() else {
            break;
        };
        let (parent, name) = nested_path.rsplit_once('/').unwrap_or(("", &nested_path));
        let parent = if parent.is_empty() { "/" } else { parent };
        // PHP stops at the name "0", and thus does not put this node there.
        if name != "0"
            && let Some(parent) = nodes.get_mut(parent)
        {
            parent.set_node(name, nested);
        }
    }
    Ok(nodes.pop().map_or_default(|(_, node)| node))
}

/// `isset($node->{$name})`.
#[must_use]
pub fn is_set(node: &RawNode, name: &str) -> bool {
    node.get(name)
        .is_some_and(|value| !matches!(value, RawValue::Value(Value::Null)))
}
