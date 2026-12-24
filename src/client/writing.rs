//! Writes nodes.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use std::any::Any;
use std::fmt::Write as _;
use std::sync::Arc;

use indexmap::{IndexMap, IndexSet};
use php_dom_xpath::NodeId;
use php2rs_compatibility_tools::regex::{Pcre, preg_quote};
use php2rs_compatibility_tools::value::{PhpArray, PhpString, Thrown, Value};
use php2rs_doctrine_dbal::ParameterType;
use php2rs_doctrine_dbal::query::{ConflictResolutionMode, QueryBuilder};
use php2rs_jackalope_jackalope::node_type::NodeProcessor;
use php2rs_jackalope_jackalope::transport::{
    AddNodeOperation, MoveNodeOperation, RemoveNodeOperation, RemovePropertyOperation,
};
use php2rs_jackalope_jackalope::{Item as _, Node};
use php2rs_phpcr_phpcr::node_type::ConstraintViolationException;
use php2rs_phpcr_phpcr::{
    ExceptionClass, ItemExistsException, ItemInterface as _, ItemNotFoundException,
    NoSuchWorkspaceException, NodeInterface, PathNotFoundException, PropertyInterface,
    PropertyType, RepositoryException, SimpleCredentials,
};
use php2rs_phpcr_phpcr_utils::PathHelper;

use super::Parent;
use super::properties::{Properties, PropsData, props_to_xml};
use super::references::{
    NodeReferences, PropertyReferences, References, Targets, id_text, unexpected,
};
use super::workspaces::message;
use crate::database::types;
use crate::support::{Platform, array, column, column_text, from_dbal, is_dbal_exception, text};
use crate::xml_document::XmlDocument;
use crate::xml_props_remover::XmlPropsRemover;

/// The types of references in the XML, also in the form of old versions.
const REFERENCE_TYPES: [&str; 4] = ["reference", "Reference", "weakreference", "WeakReference"];

/// `$dom->saveXML()`, null without a document.
fn xml(document: Option<&XmlDocument>) -> Value {
    document.map_or(Value::Null, |document| Value::from(document.save_xml()))
}

/// The error of PHP for `null->saveXML()`.
fn strings_xml(props: &PropsData) -> Result<Value, Thrown> {
    if props.strings.is_none() {
        return Err(Thrown::new(
            "Error",
            "Call to a member function saveXML() on null",
            0,
        ));
    }
    Ok(xml(props.strings.as_ref()))
}

/// A node that `copy_node` made.
struct Copy {
    path: String,
    r#type: String,
    props: PropsData,
    /// The properties that refer to a node of the copied tree.
    references: Vec<NodeId>,
}

impl Parent<'_> {
    pub fn copy_node(
        self,
        src_abs_path: &str,
        dest_abs_path: &str,
        src_workspace: Option<&str>,
    ) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        if let Some(workspace) = src_workspace
            && !self.this.workspace_exists(workspace)?
        {
            return Err(NoSuchWorkspaceException::thrown(format!(
                "Source workspace '{workspace}' does not exist."
            )));
        }
        let workspace_name = self.workspace_name()?;
        let src_workspace = src_workspace
            .filter(|name| !name.is_empty() && *name != "0")
            .unwrap_or(&workspace_name);
        let prefixes = self.namespace_prefixes()?;
        PathHelper::assert_valid_absolute_path(dest_abs_path, true, true, &prefixes)?;
        if self.system_id(src_abs_path, Some(src_workspace))?.is_none() {
            return Err(PathNotFoundException::thrown(format!(
                "Source path '{src_abs_path}' not found"
            )));
        }
        if self.path_exists(dest_abs_path)? {
            return Err(ItemExistsException::thrown(format!(
                "Cannot copy to destination path '{dest_abs_path}' that already exists."
            )));
        }
        self.assert_parent_exists(dest_abs_path)?;

        let rows = self.database()?.rows(
            "SELECT * FROM phpcr_nodes WHERE (path = ? OR path LIKE ?) AND workspace_name = ? ORDER BY depth, sort_order",
            &PhpArray::list([
                Value::from(src_abs_path),
                Value::from(format!("{src_abs_path}/%")),
                Value::from(src_workspace),
            ]),
        )?;
        let copied: IndexSet<_> = rows
            .iter()
            .map(|row| column_text(row, "identifier"))
            .collect();
        // The new identifiers by the old ones.
        let mut identifiers = IndexMap::new();
        let mut new_nodes = Vec::new();
        let mut references_to_update = References::new();
        for row in &rows {
            let path = column_text(row, "path");
            let new_path = path.replace(src_abs_path, dest_abs_path);
            let (props, properties, references) = copied_props(row, &copied)?;
            let r#type = column_text(row, "type");
            let id = self.sync_node(None, &new_path, &r#type, true, &props)?;
            if !properties.is_empty() {
                references_to_update.insert(id, NodeReferences { path, properties });
            }
            let identifier = self.identifier(&new_path);
            identifiers.insert(column_text(row, "identifier"), identifier);
            self.copy_binary_data(id, column(row, "id"))
                .map_err(unexpected(format!(
                    "Unexpected exception while copying node from {src_abs_path} to {dest_abs_path}"
                )))?;
            new_nodes.push(Copy {
                path: new_path,
                r#type,
                props,
                references,
            });
        }

        // The references in the copied tree get the new identifiers.
        for mut copy in new_nodes {
            for element in copy.references {
                let Some(document) = &mut copy.props.strings else {
                    continue;
                };
                let old = document.text_content(element);
                let new = identifiers.get(&old).cloned().unwrap_or_default();
                document.set_text_content(element, &new);
                let identifier = self.identifier(&copy.path);
                self.sync_node(
                    Some(identifier),
                    &copy.path,
                    &copy.r#type,
                    false,
                    &copy.props,
                )?;
            }
        }
        self.sync_references(&references_to_update)
    }

    /// `$this->nodeIdentifiers[$path]`.
    fn identifier(self, path: &str) -> String {
        let state = self.state();
        state
            .node_identifiers
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    fn copy_binary_data(self, new_id: i64, id: &Value) -> Result<(), Thrown> {
        self.database()?.execute_query(
            "INSERT INTO phpcr_binarydata (node_id, property_name, workspace_name, idx, data) \
             SELECT ?, b.property_name, ?, b.idx, b.data FROM phpcr_binarydata b WHERE b.node_id = ?",
            &PhpArray::list([
                Value::Int(new_id),
                Value::from(self.workspace_name()?),
                id.clone(),
            ]),
        )
    }

    fn assert_parent_exists(self, path: &str) -> Result<(), Thrown> {
        if self.path_exists(&PathHelper::get_parent_path(path)?)? {
            return Ok(());
        }
        Err(PathNotFoundException::thrown(format!(
            "Parent of the destination path '{path}' has to exist."
        )))
    }

    /// Inserts a node, or updates its properties. This gives its id.
    fn sync_node(
        self,
        uuid: Option<String>,
        path: &str,
        r#type: &str,
        is_new_node: bool,
        props: &PropsData,
    ) -> Result<i64, Thrown> {
        let uuid = uuid.unwrap_or_else(|| self.client.generate_uuid());
        let id = if is_new_node {
            self.insert_node(&uuid, path, r#type, props)?
        } else {
            let Some(id) = self.system_id(path, None)? else {
                return Err(RepositoryException::thrown(format!(
                    "nodeId for {path} not found"
                )));
            };
            self.database()?.update(
                "phpcr_nodes",
                &array([
                    ("props", strings_xml(props)?),
                    ("numerical_props", xml(props.numbers.as_ref())),
                ]),
                &array([("id", Value::Int(id))]),
            )?;
            id
        };
        self.state().node_identifiers.insert(path.to_owned(), uuid);
        self.sync_binary_data(id, &props.binary_data)?;
        let references = NodeReferences {
            path: path.to_owned(),
            properties: props.references.clone(),
        };
        self.state().references_to_update.insert(id, references);
        Ok(id)
    }

    fn insert_node(
        self,
        uuid: &str,
        path: &str,
        r#type: &str,
        props: &PropsData,
    ) -> Result<i64, Thrown> {
        let (namespace, local_name) = self.jcr_name(path)?;
        let database = self.database()?;
        let insert = "INSERT INTO phpcr_nodes (identifier, type, path, local_name, namespace, parent, workspace_name, props, numerical_props, depth, sort_order) \
            SELECT :identifier, :type, :path, :local_name, :namespace, :parent, :workspace_name, :props, :numerical_props, :depth, COALESCE(MAX(n.sort_order), 0) + 1 \
            FROM phpcr_nodes n WHERE n.parent = :parent_a";
        let parent = Value::from(PathHelper::get_parent_path(path)?);
        let params = array([
            ("identifier", Value::from(uuid)),
            ("type", Value::from(r#type)),
            ("path", Value::from(path)),
            ("local_name", Value::from(local_name)),
            ("namespace", Value::from(namespace)),
            ("parent", parent.clone()),
            ("workspace_name", Value::from(self.workspace_name()?)),
            ("props", strings_xml(props)?),
            ("numerical_props", xml(props.numbers.as_ref())),
            ("depth", depth(path)),
            ("parent_a", parent),
        ]);
        database.execute_query(insert, &params).map_err(|error| {
            if !is_dbal_exception(&error) {
                return error;
            }
            if text(&Value::String(error.message.clone())).contains("SQLSTATE[23") {
                return ItemExistsException::thrown(format!(
                    "Item {path} already exists in the database"
                ));
            }
            RepositoryException::thrown_from(
                message(
                    format!("Unknown database error while inserting item {path}: "),
                    &error,
                ),
                0,
                Some(error),
            )
        })?;
        database.last_insert_id()
    }

    /// Saves the binary values.
    ///
    /// Upstream deletes the rows of the property before each value. Thus
    /// the table has only the last value of a property with many values.
    fn sync_binary_data(
        self,
        id: i64,
        binary_data: &IndexMap<String, Vec<PhpString>>,
    ) -> Result<(), Thrown> {
        for (name, values) in binary_data {
            for (index, data) in (0..).zip(values) {
                let mut params = array([
                    ("node_id", Value::Int(id)),
                    ("property_name", Value::from(name.as_str())),
                    ("workspace_name", Value::from(self.workspace_name()?)),
                ]);
                let database = self.database()?;
                database.delete("phpcr_binarydata", &params)?;
                params.insert("idx", Value::Int(index));
                params.insert("data", Value::String(data.clone()));
                let types = types(
                    [
                        ParameterType::Integer,
                        ParameterType::String,
                        ParameterType::String,
                        ParameterType::Integer,
                        ParameterType::LargeObject,
                    ]
                    .map(Into::into),
                );
                database.insert_with("phpcr_binarydata", &params, &types)?;
            }
        }
        Ok(())
    }

    pub fn delete_nodes(self, operations: &[Arc<RemoveNodeOperation>]) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        for operation in operations {
            self.delete_node(operation.src_path())?;
        }
        Ok(())
    }

    pub fn delete_node_immediately(self, path: &str) -> Result<(), Thrown> {
        self.prepare_save()?;
        self.delete_node(path)?;
        self.finish_save()
    }

    /// Deletes a node and all nodes below it.
    fn delete_node(self, path: &str) -> Result<(), Thrown> {
        if path == "/" {
            return Err(ConstraintViolationException::thrown(
                "You can not delete the root node of a repository",
            ));
        }
        if !self.path_exists(path)? {
            return Err(ItemNotFoundException::thrown(format!(
                "No node found at {path}"
            )));
        }
        let params = PhpArray::list([
            Value::from(path),
            Value::from(format!("{path}/%")),
            Value::from(self.workspace_name()?),
        ]);
        let database = self.database()?;
        let rows = database.rows(
            "SELECT id, path FROM phpcr_nodes WHERE (path = ? OR path LIKE ?) AND workspace_name = ?",
            &params,
        )?;
        self.remember_deleted_nodes(&rows);
        let query =
            "DELETE FROM phpcr_nodes WHERE (path = ? OR path LIKE ?) AND workspace_name = ?";
        database
            .execute_query(query, &params)
            .map_err(unexpected(format!(
                "Unexpected exception while deleting node {path}"
            )))?;
        self.clean_identifier_cache(path);
        Ok(())
    }

    fn clean_identifier_cache(self, root: &str) {
        self.state().node_identifiers.retain(|path, _| {
            path.strip_prefix(root)
                .is_none_or(|rest| !rest.is_empty() && !rest.starts_with('/'))
        });
    }

    pub fn delete_properties(
        self,
        operations: &[Arc<RemovePropertyOperation>],
    ) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        // This reads the properties of each node only one time.
        let mut properties_by_node: IndexMap<_, IndexSet<_>> = IndexMap::new();
        for operation in operations {
            let node_path = PathHelper::get_parent_path(operation.src_path())?;
            let name = PathHelper::get_node_name(operation.src_path())?;
            properties_by_node
                .entry(node_path)
                .or_default()
                .insert(name);
        }
        for (node_path, names) in properties_by_node {
            let names: Vec<_> = names.into_iter().collect();
            self.remove_properties_from_node(&node_path, &names)?;
        }
        Ok(())
    }

    pub fn delete_property_immediately(self, path: &str) -> Result<(), Thrown> {
        self.prepare_save()?;
        self.assert_logged_in()?;
        let node_path = PathHelper::get_parent_path(path)?;
        let name = PathHelper::get_node_name(path)?;
        self.remove_properties_from_node(&node_path, &[name])?;
        self.finish_save()
    }

    fn remove_properties_from_node(self, path: &str, names: &[String]) -> Result<(), Thrown> {
        let Some(id) = self.system_id(path, None)? else {
            return Err(ItemNotFoundException::thrown(format!(
                "No item found at {path}"
            )));
        };
        let database = self.database()?;
        let query = "SELECT props FROM phpcr_nodes WHERE id = ?";
        let xml = database.fetch_one(query, &PhpArray::list([Value::Int(id)]))?;
        let xml = xml.as_ref().map_or_default(text);
        let removed = XmlPropsRemover::new(&xml, names).remove_props()?;
        self.delete_property_references(id, PropertyType::REFERENCE, &removed.references)?;
        self.delete_property_references(id, PropertyType::WEAKREFERENCE, &removed.weak_references)?;
        for name in &removed.binaries {
            let query = "DELETE FROM phpcr_binarydata WHERE node_id = ? AND property_name = ?";
            let params = PhpArray::list([Value::Int(id), Value::from(name.as_str())]);
            database
                .execute_query(query, &params)
                .map_err(unexpected(format!(
                    "Can not delete binaries for property {name} from `phpcr_binarydata`"
                )))?;
        }
        let params = PhpArray::list([Value::from(removed.xml), Value::Int(id)]);
        database
            .execute_query("UPDATE phpcr_nodes SET props = ? WHERE id = ?", &params)
            .map_err(unexpected(format!(
                "Unexpected exception while updating properties of {path}"
            )))
    }

    pub fn move_nodes(self, operations: &[Arc<MoveNodeOperation>]) -> Result<(), Thrown> {
        for operation in operations {
            self.move_node(operation.src_path(), operation.dst_path())?;
        }
        Ok(())
    }

    pub fn move_node_immediately(self, src: &str, dest: &str) -> Result<(), Thrown> {
        self.prepare_save()?;
        self.move_node(src, dest)?;
        self.finish_save()
    }

    /// Changes the path of a node and of all nodes below it.
    fn move_node(self, src: &str, dest: &str) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        let prefixes = self.namespace_prefixes()?;
        PathHelper::assert_valid_absolute_path(src, false, true, &prefixes)?;
        PathHelper::assert_valid_absolute_path(dest, true, true, &prefixes)?;
        if !self.path_exists(src)? {
            return Err(PathNotFoundException::thrown(format!(
                "Source path '{src}' not found"
            )));
        }
        if self.path_exists(dest)? {
            return Err(ItemExistsException::thrown(format!(
                "Cannot move '{src}' to '{dest}' because destination node already exists."
            )));
        }
        self.assert_parent_exists(dest)?;

        let rows = self.rows_to_move(src)?;
        if rows.is_empty() {
            return Ok(());
        }
        let int_type = if self.database()?.platform()? == Platform::MySql {
            "unsigned"
        } else {
            "integer"
        };
        let mut paths = String::new();
        let mut parents = String::new();
        let mut depths = String::new();
        let mut local_names = String::new();
        let mut sort_orders = String::new();
        let mut values = PhpArray::new();
        for (i, row) in rows.iter().enumerate() {
            let path = column_text(row, "path");
            let new_path = replace_start(&path, src, dest)?;
            values.insert(format!("id{i}"), column(row, "id").clone());
            values.insert(format!("path{i}"), Value::from(new_path.as_str()));
            values.insert(
                format!("parent{i}"),
                Value::from(PathHelper::get_parent_path(&new_path)?),
            );
            values.insert(format!("depth{i}"), depth(&new_path));
            let _ = write!(paths, "WHEN id = :id{i} THEN :path{i} ");
            let _ = write!(parents, "WHEN id = :id{i} THEN :parent{i} ");
            let _ = write!(
                depths,
                "WHEN id = :id{i} THEN CAST(:depth{i} AS {int_type}) "
            );
            if path == src {
                let (_, local_name) = self.jcr_name(&new_path)?;
                values.insert(format!("localname{i}"), Value::from(local_name));
                let _ = write!(local_names, "WHEN id = :id{i} THEN :localname{i} ");
                let _ = write!(
                    sort_orders,
                    "WHEN id = :id{i} THEN (SELECT * FROM ( SELECT MAX(x.sort_order) + 1 FROM phpcr_nodes x WHERE x.parent = :parent{i}) y) "
                );
            }
        }
        let ids: Vec<_> = rows.iter().map(id_text).collect();
        let query = format!(
            "UPDATE phpcr_nodes SET path = CASE {paths}END, parent = CASE {parents}END, depth = CASE {depths}END, \
             local_name = CASE {local_names}ELSE local_name END, sort_order = CASE {sort_orders}ELSE sort_order END \
             WHERE id IN ({})",
            ids.join(",")
        );
        self.database()?
            .execute_statement(&query, &values)
            .map_err(unexpected(format!(
                "Unexpected exception while moving node from {src} to {dest}"
            )))?;
        self.clean_identifier_cache(src);
        Ok(())
    }

    /// The path and the id of the nodes, locked when the database can do it.
    fn rows_to_move(self, src: &str) -> Result<Vec<PhpArray>, Thrown> {
        let database = self.database()?;
        let connection = Arc::clone(database.connection());
        let mut builder = QueryBuilder::new(&*connection);
        builder
            .select(&["path, id"])
            .from("phpcr_nodes", None)
            .r#where(
                "(path LIKE :path_prefix OR path = :path) AND workspace_name = :workspace",
                [],
            );
        if database.platform()? != Platform::Sqlite {
            builder.for_update(ConflictResolutionMode::Ordinary);
        }
        let query = builder.get_sql().map_err(|error| from_dbal(&error))?;
        database.rows(
            &query,
            &array([
                ("path_prefix", Value::from(format!("{src}/%"))),
                ("path", Value::from(src)),
                ("workspace", Value::from(self.workspace_name()?)),
            ]),
        )
    }

    pub fn reorder_children(self, node: &Node) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        let mut values = array([("absPath", Value::from(node.get_path()?))]);
        let mut cases = String::new();
        for (i, name) in node.get_node_names(None, None)?.enumerate() {
            let name: Vec<_> = <[String; 2]>::from(self.jcr_name(&name?)?)
                .into_iter()
                .filter(|part| !part.is_empty() && part != "0")
                .collect();
            values.insert(format!("name{i}"), Value::from(name.join(":")));
            values.insert(
                format!("order{i}"),
                Value::Int(i64::try_from(i).unwrap_or(i64::MAX)),
            );
            let _ = write!(cases, " WHEN :name{i} THEN :order{i}");
        }
        let query = format!(
            "UPDATE phpcr_nodes SET sort_order = CASE CONCAT(
              namespace,
              (CASE namespace WHEN '' THEN '' ELSE ':' END),
              local_name
            ){cases} ELSE sort_order END WHERE parent = :absPath"
        );
        self.database()?
            .execute_statement(&query, &values)
            .map_err(unexpected("Unexpected exception while reordering nodes"))
    }

    /// The processor that adds the properties and nodes which a node type
    /// needs. It keeps the user and the setting of its first use.
    fn node_processor(self) -> Result<NodeProcessor, Thrown> {
        let namespaces = self.get_namespaces()?;
        let auto_last_modified = self.client.base().get_auto_last_modified();
        let mut state = self.state();
        let user_id = state
            .credentials
            .as_deref()
            .and_then(|credentials| (credentials as &dyn Any).downcast_ref::<SimpleCredentials>())
            .map(|credentials| credentials.get_user_id().to_owned());
        let (user_id, auto_last_modified) = state
            .node_processor
            .get_or_insert((user_id, auto_last_modified))
            .clone();
        drop(state);
        Ok(NodeProcessor::new(user_id, namespaces, auto_last_modified))
    }

    pub fn store_nodes(self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        let mut additional = Vec::new();
        for operation in operations {
            let node = operation.node();
            let own = (&**node as &dyn Any).downcast_ref::<Node>();
            let properties = if let Some(own) = own
                && own.is_deleted()
            {
                let properties = own.get_properties_for_store_deleted_node()?;
                let properties = properties
                    .into_iter()
                    .map(|(name, property)| (name, property as Arc<dyn PropertyInterface>));
                properties.collect()
            } else {
                additional.extend(self.node_processor()?.process(node)?);
                node.get_properties(None)?.collect::<Result<_, _>>()?
            };
            self.store_node(operation.src_path(), &properties)?;
        }
        if !additional.is_empty() {
            self.this.store_nodes(&additional)?;
        }
        Ok(())
    }

    fn store_node(self, path: &str, properties: &Properties) -> Result<(), Thrown> {
        let known = self.state().node_identifiers.get(path).cloned();
        let identifier = match (known, properties.get("jcr:uuid")) {
            (Some(identifier), _) => identifier,
            (None, Some(identifier)) => text(&identifier.get_value()?),
            // A node that is not referenceable also has an identifier.
            (None, None) => self.client.generate_uuid(),
        };
        let r#type = match properties.get("jcr:primaryType") {
            Some(r#type) => text(&r#type.get_value()?),
            None => "nt:unstructured".to_owned(),
        };
        let props = props_to_xml(properties, &self.client.value_converter)?;
        self.sync_node(Some(identifier), path, &r#type, true, &props)?;
        Ok(())
    }

    pub fn update_properties(self, node: &Arc<Node>) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        // A change of properties adds no nodes.
        let as_interface: Arc<dyn NodeInterface> = Arc::clone(node) as _;
        self.node_processor()?.process(&as_interface)?;
        let identifier = node.get_identifier()?;
        let path = node.get_path()?;
        let r#type = node.get_primary_node_type()?.get_name().unwrap_or_default();
        let properties = node.get_properties(None)?.collect::<Result<_, _>>()?;
        let props = props_to_xml(&properties, &self.client.value_converter)?;
        self.sync_node(Some(identifier), &path, &r#type, false, &props)?;
        Ok(())
    }
}

/// `PathHelper::getPathDepth($path)`.
fn depth(path: &str) -> Value {
    Value::Int(i64::try_from(PathHelper::get_path_depth(path)).unwrap_or(i64::MAX))
}

/// `preg_replace($srcAbsPathPattern, $destAbsPath, $path, 1)`: text like `$1`
/// in the destination is a reference to a group.
fn replace_start(path: &str, src: &str, dest: &str) -> Result<String, Thrown> {
    let mut pattern = b"/^".to_vec();
    pattern.extend(preg_quote(src.as_bytes(), Some(b'/')));
    pattern.push(b'/');
    let replaced = Pcre::new(&pattern)
        .ok()
        .and_then(|pattern| pattern.replace(path.as_bytes(), dest.as_bytes()).ok());
    // PHP gives null, and `getParentPath()` does not take it.
    replaced
        .and_then(|path| String::from_utf8(path).ok())
        .ok_or_else(|| {
            Thrown::new(
                "TypeError",
                "PHPCR\\Util\\PathHelper::getParentPath(): Argument #1 ($path) must be of type string, null given",
                0,
            )
        })
}

type CopiedProps = (PropsData, PropertyReferences, Vec<NodeId>);

/// The properties of a node to copy, its references, and the elements of the
/// references to nodes in `copied`.
fn copied_props(row: &PhpArray, copied: &IndexSet<String>) -> Result<CopiedProps, Thrown> {
    let document = XmlDocument::parse(&column_text(row, "props")).unwrap_or_default();
    let numbers = column(row, "numerical_props");
    let numbers = numbers
        .is_truthy()
        .then(|| XmlDocument::parse(&text(numbers)).unwrap_or_default());
    let mut properties = PropertyReferences::new();
    let mut elements = Vec::new();
    for element in document.elements("sv:property") {
        let r#type = document.attribute(element, "sv:type");
        if !REFERENCE_TYPES.contains(&r#type) {
            continue;
        }
        let targets = Targets {
            r#type: PropertyType::value_from_name(r#type)?,
            values: document
                .child_elements(element, "sv:value")
                .map(|value| document.text_content(value))
                .collect(),
        };
        properties.insert(document.attribute(element, "sv:name").to_owned(), targets);
        if copied.contains(&document.text_content(element)) {
            elements.push(element);
        }
    }
    let props = PropsData {
        strings: Some(document),
        numbers,
        ..PropsData::default()
    };
    Ok((props, properties, elements))
}
