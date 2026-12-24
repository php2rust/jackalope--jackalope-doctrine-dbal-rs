//! Makes the XML of the properties.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use std::any::Any;
use std::sync::Arc;

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::datetime::{DateTime, TimeZone};
use php2rs_compatibility_tools::value::stream::{fclose, stream_get_contents};
use php2rs_compatibility_tools::value::{PhpArray, PhpString, Thrown, Value};
use php2rs_jackalope_jackalope::Property;
use php2rs_phpcr_phpcr::{
    ExceptionClass, OneOrMany, PropertyInterface, PropertyType, RepositoryException,
};
use php2rs_phpcr_phpcr_utils::ValueConverter;

use super::references::{PropertyReferences, Targets};
use crate::support::text;
use crate::xml_document::XmlDocument;

/// The namespaces in the XML of all nodes.
const XML_NAMESPACES: [(&str, &str); 6] = [
    ("xmlns:mix", "http://www.jcp.org/jcr/mix/1.0"),
    ("xmlns:nt", "http://www.jcp.org/jcr/nt/1.0"),
    ("xmlns:xs", "http://www.w3.org/2001/XMLSchema"),
    ("xmlns:jcr", "http://www.jcp.org/jcr/1.0"),
    ("xmlns:sv", "http://www.jcp.org/jcr/sv/1.0"),
    ("xmlns:rep", "internal"),
];

/// The properties of a node, by name.
pub type Properties = IndexMap<String, Arc<dyn PropertyInterface>>;

/// The properties in the form of the database.
#[derive(Debug, Default)]
pub struct PropsData {
    /// All properties; `None` for a node without a property.
    pub strings: Option<XmlDocument>,
    /// Only the properties with numbers. The order of a query uses them.
    pub numbers: Option<XmlDocument>,
    /// The values of the binary properties.
    pub binary_data: IndexMap<String, Vec<PhpString>>,
    pub references: PropertyReferences,
}

/// One property as text.
struct PropertyData {
    name: String,
    type_name: &'static str,
    is_multiple: bool,
    lengths: Vec<i64>,
    values: Vec<String>,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "converts the elements of a list"
)]
fn lossy(text: PhpString) -> String {
    text.to_string_lossy().into_owned()
}

/// Makes the XML from the properties.
pub fn props_to_xml(
    properties: &Properties,
    value_converter: &ValueConverter,
) -> Result<PropsData, Thrown> {
    let mut props = PropsData::default();
    let mut strings = Vec::new();
    let mut numbers = Vec::new();
    for property in properties.values() {
        let name = property.get_name()?;
        let r#type = property.get_type()?;
        let is_multiple = property.is_multiple()?;
        let mut is_number = false;
        let values = match r#type {
            PropertyType::WEAKREFERENCE | PropertyType::REFERENCE => {
                let values: Vec<_> = strings_of(&**property)?;
                let targets = Targets {
                    r#type,
                    values: values.clone(),
                };
                props.references.insert(name.clone(), targets);
                values
            }
            PropertyType::NAME | PropertyType::URI | PropertyType::PATH | PropertyType::STRING => {
                strings_of(&**property)?
            }
            PropertyType::DECIMAL => {
                is_number = true;
                texts(property.get_decimal()?, lossy)
            }
            PropertyType::BOOLEAN => texts(property.get_boolean()?, |value| {
                i64::from(value).to_string()
            }),
            PropertyType::LONG => {
                is_number = true;
                texts(property.get_long()?, |value| value.to_string())
            }
            PropertyType::DOUBLE => {
                is_number = true;
                texts(property.get_double()?, |value| text(&Value::Float(value)))
            }
            PropertyType::BINARY => {
                if property.is_new()? || property.is_modified()? {
                    let binaries = binaries(&**property)?;
                    let lengths = binaries.iter().map(|binary| binary.len().to_string());
                    let lengths = lengths.collect();
                    if !binaries.is_empty() {
                        props.binary_data.insert(name.clone(), binaries);
                    }
                    lengths
                } else {
                    texts(property.get_length()?, |length| length.to_string())
                }
            }
            PropertyType::DATE => dates(&**property, value_converter)?,
            other => {
                return Err(RepositoryException::thrown(format!("unknown type {other}")));
            }
        };
        let data = Arc::new(PropertyData {
            name,
            type_name: PropertyType::name_from_value(r#type)?,
            is_multiple,
            lengths: property.get_length()?.into_vec(),
            values,
        });
        if is_number {
            numbers.push(Arc::clone(&data));
        }
        strings.push(data);
    }
    props.strings = document(&strings);
    props.numbers = document(&numbers);
    Ok(props)
}

fn texts<T>(values: OneOrMany<T>, convert: impl FnMut(T) -> String) -> Vec<String> {
    values.into_vec().into_iter().map(convert).collect()
}

fn strings_of(property: &dyn PropertyInterface) -> Result<Vec<String>, Thrown> {
    Ok(texts(property.get_string()?, lossy))
}

/// The contents of the streams of a new value. This closes the streams.
fn binaries(property: &dyn PropertyInterface) -> Result<Vec<PhpString>, Thrown> {
    let streams = match (property as &dyn Any).downcast_ref::<Property>() {
        Some(property) => match property.get_value_for_storage()? {
            Value::Array(streams) => streams.values().cloned().collect(),
            // `(array) null` has no elements.
            Value::Null => Vec::new(),
            stream => vec![stream],
        },
        None => property
            .get_binary()?
            .into_vec()
            .into_iter()
            .map(Value::Resource)
            .collect(),
    };
    streams
        .into_iter()
        .map(|stream| {
            let stream = match stream {
                Value::Resource(stream) => stream,
                Value::Null => return Ok(PhpString::default()),
                other => {
                    // Jackalope keeps a text for a binary property that
                    // exists, and upstream refuses it here.
                    let message = format!(
                        "stream_get_contents(): Argument #1 ($stream) must be of type resource, \
                         {} given",
                        other.debug_type()
                    );
                    return Err(Thrown::new("TypeError", message, 0));
                }
            };
            let contents = stream_get_contents(&stream, None, -1)?;
            fclose(&stream)?;
            Ok(contents.unwrap_or_default())
        })
        .collect()
}

/// The dates in UTC as text.
fn dates(
    property: &dyn PropertyInterface,
    value_converter: &ValueConverter,
) -> Result<Vec<String>, Thrown> {
    let utc = TimeZone::identifier("UTC").unwrap_or(TimeZone::Offset(0));
    let values = property.get_date()?.into_vec().into_iter().map(|value| {
        let date = value
            .as_object()
            .and_then(|date| date.downcast_ref::<DateTime>())
            .map(|date| {
                // The date of the node does not change.
                DateTime::object(date.get().set_timezone(utc.clone()))
            });
        date.unwrap_or(value)
    });
    let values = Value::Array(PhpArray::list(values));
    let texts =
        value_converter.convert_type(&values, PropertyType::STRING, PropertyType::UNDEFINED)?;
    Ok(match &texts {
        Value::Array(texts) => texts.values().map(text).collect(),
        other => vec![text(other)],
    })
}

/// The XML for these properties, `None` without a property.
fn document(properties: &[Arc<PropertyData>]) -> Option<XmlDocument> {
    if properties.is_empty() {
        return None;
    }
    let mut document = XmlDocument::default();
    let root = document.add_element(XmlDocument::DOCUMENT, "sv:node");
    for (name, uri) in XML_NAMESPACES {
        document.set_attribute(root, name, uri);
    }
    for property in properties {
        let element = document.add_element(root, "sv:property");
        document.set_attribute(element, "sv:name", &property.name);
        document.set_attribute(element, "sv:type", property.type_name);
        let is_multiple = if property.is_multiple { "1" } else { "0" };
        document.set_attribute(element, "sv:multi-valued", is_multiple);
        for (index, value) in property.values.iter().enumerate() {
            let element = document.add_element(element, "sv:value");
            document.append_text(element, value);
            if let Some(length) = property.lengths.get(index) {
                document.set_attribute(element, "length", &length.to_string());
            }
        }
    }
    Some(document)
}
