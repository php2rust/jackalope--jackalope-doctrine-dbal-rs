//! The SQL functions that the transport adds to a connection to SQLite.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use std::any::Any;
use std::sync::Mutex;

use php_dom_xpath::{DomXPath, NodeType, Tree as _, Value as XPathValue, XNode};
use php2rs_compatibility_tools::value::ops::{to_float, to_int};
use php2rs_compatibility_tools::value::{PhpString, Thrown, Value};
use php2rs_doctrine_dbal::driver::pdo_sqlite::Inner;
use php2rs_phpcr_phpcr::poison::IgnorePoison;
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::{Value as SqlValue, ValueRef};

use crate::support::text;
use crate::xml_document::XmlDocument;

/// Adds `EXTRACTVALUE` and `CONCAT` to the connection.
#[expect(
    clippy::significant_drop_tightening,
    reason = "both functions need the connection"
)]
pub fn register(connection: &(dyn Any + Send + Sync)) -> Result<(), Thrown> {
    let Some(connection) = connection.downcast_ref::<Mutex<Inner>>() else {
        return Err(Thrown::new(
            "TypeError",
            "Jackalope\\Transport\\DoctrineDBAL\\Client::registerSqliteFunctions(): \
             Argument #1 ($sqliteConnection) must be of type PDO, SQLite3 given",
            0,
        ));
    };
    let inner = connection.lock().ignore_poison();
    let connection = inner.connection();
    let flags = FunctionFlags::SQLITE_UTF8;
    connection
        .create_scalar_function("EXTRACTVALUE", 2, flags, extract_value)
        .and_then(|()| connection.create_scalar_function("CONCAT", -1, flags, concat))
        .map_err(|error| Thrown::new("PDOException", error.to_string(), 0))
}

/// The argument as a value of PHP.
fn argument(context: &Context<'_>, index: usize) -> Value {
    match context.get_raw(index) {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => Value::Int(value),
        ValueRef::Real(value) => Value::Float(value),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Value::String(PhpString::from(bytes)),
    }
}

fn argument_text(context: &Context<'_>, index: usize) -> String {
    text(&argument(context, index))
}

/// `implode('', func_get_args())`.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the type of a function for SQLite"
)]
fn concat(context: &mut Context<'_>) -> rusqlite::Result<String> {
    Ok((0..context.len())
        .map(|index| argument_text(context, index))
        .collect())
}

/// Reads a value from XML. The type of the result is the one that PDO gives
/// SQLite.
fn extract_value(context: &mut Context<'_>) -> rusqlite::Result<SqlValue> {
    if argument(context, 0).is_null() {
        return Ok(SqlValue::Null);
    }
    let xml = argument_text(context, 0);
    if xml.is_empty() {
        return Err(error(
            "DOMDocument::loadXML(): Argument #1 ($source) must not be empty",
        ));
    }
    let document = XmlDocument::parse(&xml).unwrap_or_default();
    let expression = argument_text(context, 1);
    evaluate(&document, &expression)
}

/// An error of PHP in a function, which stops the statement.
fn error(message: &str) -> rusqlite::Error {
    rusqlite::Error::UserFunctionError(message.into())
}

fn evaluate(document: &XmlDocument, expression: &str) -> rusqlite::Result<SqlValue> {
    let mut xpath = DomXPath::new(document);
    // PHP registers the namespaces of the document element.
    let children = document.children(document.root());
    let element = children
        .iter()
        .find(|&&child| document.node_type(child) == NodeType::Element);
    for (prefix, uri) in element.map_or_default(|&element| document.namespaces(element)) {
        xpath.register_namespace(&prefix, &uri);
    }
    let nodes = match xpath.evaluate(expression.as_bytes(), None) {
        // PDO changes `true` and `false` to text.
        Ok(XPathValue::Boolean(true)) => return Ok(SqlValue::Text("1".to_owned())),
        Ok(XPathValue::Boolean(false)) | Err(_) => return Ok(SqlValue::Text(String::new())),
        Ok(XPathValue::Number(number)) => return Ok(SqlValue::Real(number)),
        Ok(XPathValue::String(text)) => return Ok(SqlValue::Text(text)),
        Ok(XPathValue::NodeSet(nodes)) => nodes,
    };
    let Some(&node) = nodes.first() else {
        return Ok(SqlValue::Null);
    };
    let content = xpath.string_value(node);
    let parent = match node {
        XNode::Node(node) => document.parent(node),
        other => Some(other.owner()),
    };
    // The document has no attributes.
    let parent = parent
        .filter(|&parent| document.node_type(parent) == NodeType::Element)
        .ok_or_else(|| error("Call to a member function getNamedItem() on null"))?;
    let r#type = document
        .attributes(parent)
        .into_iter()
        .find(|attribute| attribute.name.local == "type");
    Ok(match r#type.as_ref().map(|r#type| r#type.value.as_str()) {
        Some("long") => SqlValue::Integer(to_int(&Value::from(content))),
        Some("double") => SqlValue::Real(to_float(&Value::from(content))),
        _ => SqlValue::Text(content),
    })
}
