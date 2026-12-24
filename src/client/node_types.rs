//! The node types of the user.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use std::sync::Arc;

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_jackalope_jackalope::node_type::{
    ItemDefinitionData, NodeDefinitionData, NodeTypeData, PropertyDefinitionData,
};
use php2rs_jackalope_jackalope::transport::StandardNodeTypes;
use php2rs_phpcr_phpcr::node_type::{
    ItemDefinitionInterface, NodeDefinitionInterface, NodeTypeDefinitionInterface,
    NodeTypeExistsException, PropertyDefinitionInterface,
};
use php2rs_phpcr_phpcr::{ExceptionClass, RepositoryException};

use super::Parent;
use crate::database::{Database, number};
use crate::support::{array, column, column_text, text};

const QUERY: &str = "
SELECT
phpcr_type_nodes.name AS node_name, phpcr_type_nodes.is_abstract AS node_abstract,
phpcr_type_nodes.is_mixin AS node_mixin, phpcr_type_nodes.queryable AS node_queryable,
phpcr_type_nodes.orderable_child_nodes AS node_has_orderable_child_nodes,
phpcr_type_nodes.primary_item AS node_primary_item_name, phpcr_type_nodes.supertypes AS declared_super_type_names,
phpcr_type_props.name AS property_name, phpcr_type_props.auto_created AS property_auto_created,
phpcr_type_props.mandatory AS property_mandatory, phpcr_type_props.protected AS property_protected,
phpcr_type_props.on_parent_version AS property_on_parent_version,
phpcr_type_props.required_type AS property_required_type, phpcr_type_props.multiple AS property_multiple,
phpcr_type_props.fulltext_searchable AS property_fulltext_searchable,
phpcr_type_props.query_orderable AS property_query_orderable, phpcr_type_props.default_value as property_default_value,
phpcr_type_childs.name AS child_name, phpcr_type_childs.auto_created AS child_auto_created,
phpcr_type_childs.mandatory AS child_mandatory, phpcr_type_childs.protected AS child_protected,
phpcr_type_childs.on_parent_version AS child_on_parent_version, phpcr_type_childs.default_type AS child_default_type,
phpcr_type_childs.primary_types AS child_primary_types
FROM
phpcr_type_nodes
LEFT JOIN
phpcr_type_props ON phpcr_type_nodes.node_type_id = phpcr_type_props.node_type_id
LEFT JOIN
phpcr_type_childs ON phpcr_type_nodes.node_type_id = phpcr_type_childs.node_type_id
";

/// `(bool) $row[$column]`.
fn flag(row: &PhpArray, name: &str) -> bool {
    column(row, name).is_truthy()
}

/// `$row[$column]`, `None` for null.
fn optional(row: &PhpArray, name: &str) -> Option<String> {
    let value = column(row, name);
    (!value.is_null()).then(|| text(value))
}

/// `array_filter(explode(' ', $row[$column]))`.
fn names(row: &PhpArray, name: &str) -> Vec<String> {
    column_text(row, name)
        .split(' ')
        .filter(|name| !name.is_empty() && *name != "0")
        .map(str::to_owned)
        .collect()
}

/// The part that properties and child nodes have.
///
/// Upstream changes `onParentVersion` to `true` or `false`; the number here
/// is 1 or 0.
fn item(row: &PhpArray, node_type: &str, name: String, prefix: &str) -> ItemDefinitionData {
    let flag = |name: &str| flag(row, &format!("{prefix}_{name}"));
    ItemDefinitionData {
        declaring_node_type: Some(node_type.to_owned()),
        name: Some(name),
        is_auto_created: flag("auto_created"),
        is_mandatory: flag("mandatory"),
        is_protected: flag("protected"),
        on_parent_version: i64::from(flag("on_parent_version")),
    }
}

fn node_type(row: &PhpArray, name: &str) -> NodeTypeData {
    NodeTypeData {
        name: name.to_owned(),
        is_abstract: flag(row, "node_abstract"),
        is_mixin: flag(row, "node_mixin"),
        is_queryable: flag(row, "node_queryable"),
        has_orderable_child_nodes: flag(row, "node_has_orderable_child_nodes"),
        primary_item_name: optional(row, "node_primary_item_name"),
        declared_super_type_names: names(row, "declared_super_type_names"),
        declared_property_definitions: Vec::new(),
        declared_node_definitions: Vec::new(),
    }
}

/// The definition of a property.
///
/// Upstream writes the operators and the flags for the search and the order
/// with names that Jackalope does not read. Thus they are empty.
fn property_definition(row: &PhpArray, node_type: &str, name: String) -> PropertyDefinitionData {
    PropertyDefinitionData {
        item: item(row, node_type, name, "property"),
        required_type: number(row, "property_required_type"),
        value_constraints: Vec::new(),
        default_values: vec![column(row, "property_default_value").clone()],
        is_multiple: flag(row, "property_multiple"),
        available_query_operators: Vec::new(),
        is_full_text_searchable: false,
        is_query_orderable: false,
    }
}

fn child_definition(row: &PhpArray, node_type: &str, name: String) -> NodeDefinitionData {
    NodeDefinitionData {
        item: item(row, node_type, name, "child"),
        required_primary_type_names: Some(names(row, "child_primary_types")),
        default_primary_type_name: optional(row, "child_default_type"),
        allows_same_name_siblings: false,
    }
}

/// A name for the database, null for none.
fn nullable(name: Option<String>) -> Value {
    name.map_or(Value::Null, Value::from)
}

/// `$flag ? 1 : 0`.
fn bit(flag: bool) -> Value {
    Value::Int(i64::from(flag))
}

/// The columns that properties and child nodes have.
fn item_columns(id: &Value, item: &(impl ItemDefinitionInterface + ?Sized)) -> PhpArray {
    array([
        ("node_type_id", id.clone()),
        ("name", nullable(item.get_name())),
        ("protected", bit(item.is_protected())),
        ("mandatory", bit(item.is_mandatory())),
        ("auto_created", bit(item.is_auto_created())),
        (
            "on_parent_version",
            Value::Int(item.get_on_parent_version()),
        ),
    ])
}

fn insert_property(
    database: &Database,
    id: &Value,
    property: &dyn PropertyDefinitionInterface,
) -> Result<(), Thrown> {
    let mut data = item_columns(id, property);
    let default = property
        .get_default_values()
        .and_then(|values| values.into_iter().next());
    for (name, value) in [
        ("multiple", bit(property.is_multiple())),
        (
            "fulltext_searchable",
            bit(property.is_full_text_searchable()),
        ),
        ("query_orderable", bit(property.is_query_orderable())),
        ("required_type", Value::Int(property.get_required_type())),
        // Upstream does not save the operators.
        ("query_operators", Value::Int(0)),
        ("default_value", default.unwrap_or(Value::Null)),
    ] {
        data.insert(name, value);
    }
    database.insert("phpcr_type_props", &data)
}

fn insert_child(
    database: &Database,
    id: &Value,
    child: &dyn NodeDefinitionInterface,
) -> Result<(), Thrown> {
    let mut data = item_columns(id, child);
    let types = child.get_required_primary_type_names().unwrap_or_default();
    data.insert("primary_types", Value::from(types.join(" ")));
    data.insert(
        "default_type",
        nullable(child.get_default_primary_type_name()),
    );
    database.insert("phpcr_type_childs", &data)
}

impl Parent<'_> {
    pub fn get_node_types(self, node_types: &[String]) -> Result<Vec<NodeTypeData>, Thrown> {
        let mut types: IndexMap<_, _> = StandardNodeTypes::get_node_type_data()
            .into_iter()
            .map(|data| (data.name.clone(), data))
            .collect();
        for (name, data) in self.this.fetch_user_node_types()? {
            types.entry(name).or_insert(data);
        }
        if !node_types.is_empty() {
            types.retain(|name, _| node_types.contains(name));
        }
        Ok(types.into_values().collect())
    }

    /// The node types in the database, by name.
    ///
    /// A node type with many properties and many child nodes has each
    /// definition many times, as upstream has it: the query joins the two
    /// tables.
    pub fn fetch_user_node_types(self) -> Result<IndexMap<String, NodeTypeData>, Thrown> {
        let mut types = IndexMap::new();
        for row in self.database()?.rows(QUERY, &PhpArray::new())? {
            let name = column_text(&row, "node_name");
            let data = types
                .entry(name.clone())
                .or_insert_with(|| node_type(&row, &name));
            if let Some(property) = optional(&row, "property_name") {
                data.declared_property_definitions
                    .push(property_definition(&row, &name, property));
            }
            if let Some(child) = optional(&row, "child_name") {
                data.declared_node_definitions
                    .push(child_definition(&row, &name, child));
            }
        }
        Ok(types)
    }

    pub fn register_node_types(
        self,
        types: &[Arc<dyn NodeTypeDefinitionInterface>],
        allow_update: bool,
    ) -> Result<(), Thrown> {
        let builtin_types = StandardNodeTypes::get_node_type_data();
        for r#type in types {
            let name = r#type.get_name();
            let shown = name.clone().unwrap_or_default();
            if builtin_types.iter().any(|builtin| builtin.name == shown) {
                return Err(RepositoryException::thrown(format!(
                    "{shown}: can't reregister built-in node type."
                )));
            }
            let database = self.database()?;
            let name = nullable(name);
            let query = "SELECT * FROM phpcr_type_nodes WHERE name = ?";
            let id = database.fetch_one(query, &PhpArray::list([name.clone()]))?;
            let supertypes = r#type.get_declared_supertype_names().join(" ");
            let data = array([
                ("name", name),
                ("supertypes", Value::from(supertypes)),
                ("is_abstract", bit(r#type.is_abstract())),
                ("is_mixin", bit(r#type.is_mixin())),
                ("queryable", bit(r#type.is_queryable())),
                (
                    "orderable_child_nodes",
                    bit(r#type.has_orderable_child_nodes()),
                ),
                ("primary_item", nullable(r#type.get_primary_item_name())),
            ]);
            let id = if let Some(id) = id {
                if !allow_update {
                    return Err(NodeTypeExistsException::thrown(format!(
                        "Could not register node type with the name '{shown}'."
                    )));
                }
                let criteria = array([("node_type_id", id.clone())]);
                database.update("phpcr_type_nodes", &data, &criteria)?;
                database.delete("phpcr_type_props", &criteria)?;
                database.delete("phpcr_type_childs", &criteria)?;
                id
            } else {
                database.insert("phpcr_type_nodes", &data)?;
                Value::Int(database.last_insert_id()?)
            };
            for property in r#type
                .get_declared_property_definitions()
                .unwrap_or_default()
            {
                insert_property(&database, &id, &*property)?;
            }
            for child in r#type
                .get_declared_child_node_definitions()
                .unwrap_or_default()
            {
                insert_child(&database, &id, &*child)?;
            }
        }
        Ok(())
    }
}
