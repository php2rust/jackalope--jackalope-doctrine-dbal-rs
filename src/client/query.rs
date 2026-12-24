//! Runs queries.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_jackalope_jackalope::query::{Query, RawColumn, RawRow};
use php2rs_jackalope_jackalope::{RawNode, RawValue};
use php2rs_phpcr_phpcr::ExceptionClass;
use php2rs_phpcr_phpcr::query::qom::{
    ColumnInterface, QueryObjectModelInterface, SelectorInterface as _,
};
use php2rs_phpcr_phpcr::query::{InvalidQueryException, query_interface};
use php2rs_phpcr_phpcr_utils::qom::Sql2ToQomQueryConverter;

use super::Parent;
use super::reading::is_set;
use crate::query::{QomWalker, WalkedQuery};
use crate::support::{column, is_exception, text};
use crate::xml_parser::XmlToPropsParser;

const RESERVED_NAMES: [&str; 2] = ["jcr:path", "jcr:score"];

/// `$selector->getSelectorName() ?: $selector->getNodeTypeName()`.
fn or<'a>(name: &'a str, other: &'a str) -> &'a str {
    if name.is_empty() || name == "0" {
        other
    } else {
        name
    }
}

fn raw_column(name: impl Into<String>, value: Value, selector_name: &str) -> RawColumn {
    RawColumn {
        name: name.into(),
        value,
        selector_name: Some(selector_name.to_owned()),
    }
}

/// `$node->{$name}` when it is a value.
fn value(node: Option<&RawNode>, name: &str) -> Option<Value> {
    let node = node?;
    if !is_set(node, name) {
        return None;
    }
    match node.get(name)? {
        RawValue::Value(value) => Some(value.clone()),
        RawValue::Node(_) => None,
    }
}

/// Makes the rows of the result.
struct Rows<'a> {
    walked: &'a WalkedQuery,
    columns: Vec<&'a dyn ColumnInterface>,
    primary_type: &'a str,
    /// The properties of the last node of each selector.
    properties: IndexMap<String, RawNode>,
    /// Columns that a query without columns also gives. Upstream keeps them
    /// from one row to the next.
    standard_columns: IndexMap<String, IndexMap<&'static str, Value>>,
}

impl Rows<'_> {
    /// The start of the names of the columns in SQL.
    fn column_prefix(&self, selector_name: &str) -> String {
        let aliases = &self.walked.aliases;
        let alias = aliases.get(selector_name).or_else(|| aliases.get(""));
        format!("{}_", alias.map_or("", String::as_str))
    }

    fn row(&mut self, parent: Parent<'_>, row: &PhpArray) -> Result<RawRow, Thrown> {
        let mut result = Vec::new();
        for selector in &self.walked.selectors {
            let node_type = selector.get_node_type_name();
            let selector_name = or(selector.get_selector_name(), node_type);
            let prefix = self.column_prefix(selector_name);
            let path = column(row, &format!("{prefix}path"));
            if self.primary_type == node_type {
                result.push(raw_column("jcr:path", path.clone(), selector_name));
            }
            result.push(raw_column("jcr:path", path.clone(), selector_name));
            result.push(raw_column("jcr:score", Value::Int(0), selector_name));
            if self.columns.is_empty() {
                result.push(raw_column(
                    format!("{selector_name}.jcr:primaryType"),
                    Value::from(self.primary_type),
                    selector_name,
                ));
            }
            let props = column(row, &format!("{prefix}props"));
            let properties = if matches!(props, Value::String(_)) {
                let names = self.property_names(selector_name);
                let converter = parent.client.value_converter.clone();
                XmlToPropsParser::new(&text(props), converter, Some(&names)).parse()?
            } else {
                RawNode::new()
            };
            for name in ["jcr:createdBy", "jcr:created"] {
                if let Some(value) = value(Some(&properties), name) {
                    self.standard_columns
                        .entry(selector_name.to_owned())
                        .or_default()
                        .insert(name, value);
                }
            }
            self.properties.insert(selector_name.to_owned(), properties);
        }
        for column in &self.columns {
            let selector_name = column.get_selector_name();
            let property_name = column.get_property_name().unwrap_or_default();
            let column_name = column.get_column_name().unwrap_or_default();
            if RESERVED_NAMES.contains(&column_name) {
                return Err(InvalidQueryException::thrown(format!(
                    "Cannot reserved name \"{column_name}\". Reserved names are \"{}\"",
                    RESERVED_NAMES.join("\", \"")
                )));
            }
            let property = value(self.properties.get(selector_name), property_name);
            if let Some(columns) = self.standard_columns.get_mut(selector_name) {
                columns.shift_remove(property_name);
            }
            let name = if column_name == property_name && property.is_some() {
                format!("{selector_name}.{property_name}")
            } else {
                column_name.to_owned()
            };
            let value = if property_name == "jcr:uuid" {
                let prefix = self.column_prefix(selector_name);
                self::column(row, &format!("{prefix}identifier")).clone()
            } else {
                property.unwrap_or_else(|| Value::from(""))
            };
            result.push(raw_column(
                name,
                value,
                or(selector_name, self.primary_type),
            ));
        }
        for (selector_name, columns) in &self.standard_columns {
            for (name, value) in columns {
                result.push(raw_column(
                    format!("{}.{name}", self.primary_type),
                    value.clone(),
                    selector_name,
                ));
            }
        }
        Ok(result)
    }

    /// The properties that the query needs for a selector.
    fn property_names(&self, selector_name: &str) -> Vec<String> {
        if self.columns.is_empty() {
            // Jackrabbit always gives these two.
            return ["jcr:created", "jcr:createdBy"].map(str::to_owned).to_vec();
        }
        self.columns
            .iter()
            .filter(|column| {
                let name = column.get_selector_name();
                name.is_empty() || name == "0" || name == selector_name
            })
            .filter_map(|column| column.get_property_name())
            .map(str::to_owned)
            .collect()
    }
}

impl Parent<'_> {
    pub fn query(self, query: &dyn Query) -> Result<Vec<RawRow>, Thrown> {
        self.assert_logged_in()?;
        let (limit, offset) = (query.get_limit(), query.get_offset());
        if let Some(qom) = query.as_query_object_model() {
            return self.run(qom, limit, offset);
        }
        let statement = query.get_statement()?;
        let factory = &self.client.factory;
        let factory = factory.query_object_model_factory(factory, None);
        let qom = Sql2ToQomQueryConverter::new(factory, None)
            .parse(&statement)
            .map_err(|error| {
                if is_exception(&error) {
                    let message = format!("Invalid query: {statement}");
                    InvalidQueryException::thrown_from(message, 0, Some(error))
                } else {
                    error
                }
            })?;
        self.run(&*qom, limit, offset)
    }

    fn run(
        self,
        qom: &dyn QueryObjectModelInterface,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<Vec<RawRow>, Thrown> {
        let manager = self.client.node_type_manager()?;
        let database = self.database()?;
        let connection = database.connection().clone();
        let namespaces = self.this.get_namespaces()?;
        let walked = QomWalker::new(&*manager, connection, namespaces)?
            .walk_qom_query(qom, limit, offset)?;
        let primary_type = walked.selectors.first().map_or("", |selector| {
            or(selector.get_selector_name(), selector.get_node_type_name())
        });
        let columns = qom.get_columns();
        let mut rows = Rows {
            walked: &walked,
            columns: columns.iter().map(|column| &**column).collect(),
            primary_type,
            properties: IndexMap::new(),
            standard_columns: IndexMap::new(),
        };
        let params = PhpArray::list([Value::from(self.workspace_name()?)]);
        database
            .rows(&walked.sql, &params)?
            .iter()
            .map(|row| rows.row(self, row))
            .collect()
    }
}

/// The languages of the queries.
pub fn supported_query_languages() -> Vec<String> {
    [
        query_interface::JCR_SQL2,
        query_interface::JCR_JQOM,
        query_interface::SQL,
    ]
    .map(str::to_owned)
    .to_vec()
}
