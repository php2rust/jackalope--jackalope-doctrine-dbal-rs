//! The values that the cached client keeps in its caches: the arrays and
//! `stdClass` objects of PHP.
//!
//! Upstream: none

use php2rs_compatibility_tools::value::object::StdClass;
use php2rs_compatibility_tools::value::{Key, PhpArray, Value};
use php2rs_jackalope_jackalope::node_type::{
    ItemDefinitionData, NodeDefinitionData, NodeTypeData, PropertyDefinitionData,
};
use php2rs_jackalope_jackalope::query::{RawColumn, RawRow};
use php2rs_jackalope_jackalope::{RawNode, RawValue};

use crate::database::number;
use crate::support::{array, column, column_text, list, text};

/// Data that a cache can keep.
pub trait Cached: Sized {
    fn to_value(&self) -> Value;

    /// `None` for a value of another form.
    fn from_value(value: &Value) -> Option<Self>;
}

impl Cached for String {
    fn to_value(&self) -> Value {
        Value::from(self.as_str())
    }

    fn from_value(value: &Value) -> Option<Self> {
        matches!(value, Value::String(_)).then(|| text(value))
    }
}

impl<T: Cached> Cached for Vec<T> {
    fn to_value(&self) -> Value {
        Value::Array(PhpArray::list(self.iter().map(T::to_value)))
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(values) = value else {
            return None;
        };
        values.values().map(T::from_value).collect()
    }
}

/// An array with texts as its keys.
impl<T: Cached> Cached for Vec<(String, T)> {
    fn to_value(&self) -> Value {
        let entries = self.iter().map(|(key, value)| (key, value.to_value()));
        Value::Array(entries.map(|(key, value)| (key.as_str(), value)).collect())
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(values) = value else {
            return None;
        };
        values
            .iter()
            .map(|(key, value)| Some((key_text(key), T::from_value(value)?)))
            .collect()
    }
}

fn key_text(key: &Key) -> String {
    match key {
        Key::Int(key) => key.to_string(),
        Key::Str(key) => key.to_string_lossy().into_owned(),
    }
}

impl Cached for RawNode {
    fn to_value(&self) -> Value {
        StdClass::object(
            self.iter()
                .map(|(name, value)| {
                    let value = match value {
                        RawValue::Node(node) => node.to_value(),
                        RawValue::Value(value) => value.clone(),
                    };
                    (name, value)
                })
                .collect(),
        )
    }

    fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        object.downcast_ref::<StdClass>()?;
        let mut node = Self::new();
        for (name, value) in object.properties().iter() {
            let name = key_text(name);
            match Self::from_value(value) {
                Some(child) => node.set_node(name, child),
                None => node.set(name, value.clone()),
            }
        }
        Some(node)
    }
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::Null, Value::from)
}

fn optional_text(row: &PhpArray, name: &str) -> Option<String> {
    let value = column(row, name);
    (!value.is_null()).then(|| text(value))
}

fn flag(row: &PhpArray, name: &str) -> bool {
    column(row, name).is_truthy()
}

fn texts(row: &PhpArray, name: &str) -> Vec<String> {
    match column(row, name) {
        Value::Array(texts) => texts.values().map(text).collect(),
        _ => Vec::new(),
    }
}

/// The entries that properties and child nodes have.
fn item(item: &ItemDefinitionData) -> PhpArray {
    array([
        (
            "declaringNodeType",
            optional(item.declaring_node_type.as_deref()),
        ),
        ("name", optional(item.name.as_deref())),
        ("isAutoCreated", Value::Bool(item.is_auto_created)),
        ("isMandatory", Value::Bool(item.is_mandatory)),
        ("isProtected", Value::Bool(item.is_protected)),
        ("onParentVersion", Value::Int(item.on_parent_version)),
    ])
}

fn item_from(row: &PhpArray) -> ItemDefinitionData {
    ItemDefinitionData {
        declaring_node_type: optional_text(row, "declaringNodeType"),
        name: optional_text(row, "name"),
        is_auto_created: flag(row, "isAutoCreated"),
        is_mandatory: flag(row, "isMandatory"),
        is_protected: flag(row, "isProtected"),
        on_parent_version: number(row, "onParentVersion"),
    }
}

impl Cached for PropertyDefinitionData {
    fn to_value(&self) -> Value {
        let mut data = item(&self.item);
        let defaults = PhpArray::list(self.default_values.iter().cloned());
        for (name, value) in [
            ("requiredType", Value::Int(self.required_type)),
            (
                "valueConstraints",
                list(self.value_constraints.iter().map(String::as_str)),
            ),
            ("defaultValues", Value::Array(defaults)),
            ("multiple", Value::Bool(self.is_multiple)),
            (
                "availableQueryOperators",
                list(self.available_query_operators.iter().map(String::as_str)),
            ),
            (
                "fullTextSearchable",
                Value::Bool(self.is_full_text_searchable),
            ),
            ("queryOrderable", Value::Bool(self.is_query_orderable)),
        ] {
            data.insert(name, value);
        }
        Value::Array(data)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(row) = value else {
            return None;
        };
        Some(Self {
            item: item_from(row),
            required_type: number(row, "requiredType"),
            value_constraints: texts(row, "valueConstraints"),
            default_values: match column(row, "defaultValues") {
                Value::Array(values) => values.values().cloned().collect(),
                _ => Vec::new(),
            },
            is_multiple: flag(row, "multiple"),
            available_query_operators: texts(row, "availableQueryOperators"),
            is_full_text_searchable: flag(row, "fullTextSearchable"),
            is_query_orderable: flag(row, "queryOrderable"),
        })
    }
}

impl Cached for NodeDefinitionData {
    fn to_value(&self) -> Value {
        let mut data = item(&self.item);
        let types = self.required_primary_type_names.as_deref();
        for (name, value) in [
            (
                "allowsSameNameSiblings",
                Value::Bool(self.allows_same_name_siblings),
            ),
            (
                "defaultPrimaryTypeName",
                optional(self.default_primary_type_name.as_deref()),
            ),
            (
                "requiredPrimaryTypeNames",
                types.map_or(Value::Null, |types| list(types.iter().map(String::as_str))),
            ),
        ] {
            data.insert(name, value);
        }
        Value::Array(data)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(row) = value else {
            return None;
        };
        let types = column(row, "requiredPrimaryTypeNames");
        Some(Self {
            item: item_from(row),
            required_primary_type_names: (!types.is_null())
                .then(|| texts(row, "requiredPrimaryTypeNames")),
            default_primary_type_name: optional_text(row, "defaultPrimaryTypeName"),
            allows_same_name_siblings: flag(row, "allowsSameNameSiblings"),
        })
    }
}

impl Cached for NodeTypeData {
    fn to_value(&self) -> Value {
        let supertypes = self.declared_super_type_names.iter().map(String::as_str);
        Value::Array(array([
            ("name", Value::from(self.name.as_str())),
            ("isAbstract", Value::Bool(self.is_abstract)),
            ("isMixin", Value::Bool(self.is_mixin)),
            ("isQueryable", Value::Bool(self.is_queryable)),
            (
                "hasOrderableChildNodes",
                Value::Bool(self.has_orderable_child_nodes),
            ),
            (
                "primaryItemName",
                optional(self.primary_item_name.as_deref()),
            ),
            ("declaredSuperTypeNames", list(supertypes)),
            (
                "declaredPropertyDefinitions",
                self.declared_property_definitions.to_value(),
            ),
            (
                "declaredNodeDefinitions",
                self.declared_node_definitions.to_value(),
            ),
        ]))
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(row) = value else {
            return None;
        };
        let properties = column(row, "declaredPropertyDefinitions");
        let nodes = column(row, "declaredNodeDefinitions");
        Some(Self {
            name: column_text(row, "name"),
            is_abstract: flag(row, "isAbstract"),
            is_mixin: flag(row, "isMixin"),
            is_queryable: flag(row, "isQueryable"),
            has_orderable_child_nodes: flag(row, "hasOrderableChildNodes"),
            primary_item_name: optional_text(row, "primaryItemName"),
            declared_super_type_names: texts(row, "declaredSuperTypeNames"),
            declared_property_definitions: Cached::from_value(properties)?,
            declared_node_definitions: Cached::from_value(nodes)?,
        })
    }
}

/// A column of a row, and thus [`RawRow`] is a list of these.
impl Cached for RawColumn {
    fn to_value(&self) -> Value {
        Value::Array(array([
            ("dcr:name", Value::from(self.name.as_str())),
            ("dcr:value", self.value.clone()),
            ("dcr:selectorName", optional(self.selector_name.as_deref())),
        ]))
    }

    fn from_value(value: &Value) -> Option<Self> {
        let Value::Array(row) = value else {
            return None;
        };
        Some(Self {
            name: column_text(row, "dcr:name"),
            value: column(row, "dcr:value").clone(),
            selector_name: optional_text(row, "dcr:selectorName"),
        })
    }
}

/// The rows of a query.
pub type Rows = Vec<RawRow>;
