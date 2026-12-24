//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/XmlParser/XmlToPropsParser.php

use std::mem;

use php2rs_compatibility_tools::value::datetime::{DateTime, date_default_timezone_get};
use php2rs_compatibility_tools::value::ops::{to_float, to_int};
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_jackalope_jackalope::RawNode;
use php2rs_phpcr_phpcr::PropertyType;
use php2rs_phpcr_phpcr_utils::ValueConverter;

use crate::sax::{self, Attributes, Handler, attribute};

/// Makes the data of a node from the XML in the column `props`.
#[derive(Debug)]
pub struct XmlToPropsParser<'a> {
    xml: &'a str,
    value_converter: ValueConverter,
    property_names: Option<&'a [String]>,
}

impl<'a> XmlToPropsParser<'a> {
    /// Reads all properties, or only those with these names.
    #[must_use]
    pub const fn new(
        xml: &'a str,
        value_converter: ValueConverter,
        property_names: Option<&'a [String]>,
    ) -> Self {
        Self {
            xml,
            value_converter,
            property_names,
        }
    }

    /// The properties, each with its type (a number) behind the name with
    /// `:`. A binary property has only the lengths of its values there.
    ///
    /// # Errors
    ///
    /// The error for a type that does not exist, or for a value that its
    /// type does not permit. A fault in the XML gives no error: the data has
    /// the properties before it.
    pub fn parse(&self) -> Result<RawNode, Thrown> {
        let mut state = State {
            parser: self,
            property: None,
            current_tag: None,
            current_values: Vec::new(),
            current_value_data: String::new(),
            current_prop_data: String::new(),
            data: RawNode::new(),
        };
        sax::parse(self.xml, &mut state)?;
        Ok(state.data)
    }

    fn convert(&self, r#type: i64, value: &str) -> Result<Value, Thrown> {
        let text = Value::from(value);
        Ok(match r#type {
            PropertyType::BOOLEAN => Value::Bool(text.is_truthy()),
            PropertyType::LONG | PropertyType::BINARY => Value::Int(to_int(&text)),
            PropertyType::DATE if text.is_truthy() => self.date(&text)?,
            PropertyType::NAME
            | PropertyType::URI
            | PropertyType::WEAKREFERENCE
            | PropertyType::REFERENCE
            | PropertyType::PATH
            | PropertyType::DECIMAL
            | PropertyType::DATE
            | PropertyType::STRING => text,
            PropertyType::DOUBLE => Value::Float(to_float(&text)),
            other => {
                return Err(Thrown::new(
                    "InvalidArgumentException",
                    format!("Type with constant {other} not found."),
                    0,
                ));
            }
        })
    }

    /// The date in the default time zone, as text.
    fn date(&self, text: &Value) -> Result<Value, Thrown> {
        let date =
            self.value_converter
                .convert_type(text, PropertyType::DATE, PropertyType::STRING)?;
        if let Some(date) = date
            .as_object()
            .and_then(|date| date.downcast_ref::<DateTime>())
        {
            date.set_timezone(date_default_timezone_get());
        }
        self.value_converter
            .convert_type(&date, PropertyType::STRING, PropertyType::DATE)
    }
}

/// The property that the parser reads.
struct Property {
    name: String,
    r#type: i64,
    is_multi_valued: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Property,
    Value,
    Other,
}

impl Tag {
    fn new(name: &str) -> Self {
        match name {
            "SV:PROPERTY" => Self::Property,
            "SV:VALUE" => Self::Value,
            _ => Self::Other,
        }
    }
}

struct State<'a> {
    parser: &'a XmlToPropsParser<'a>,
    property: Option<Property>,
    current_tag: Option<Tag>,
    current_values: Vec<Value>,
    current_value_data: String,
    current_prop_data: String,
    data: RawNode,
}

impl Handler for State<'_> {
    fn start(&mut self, name: &str, attributes: &Attributes) -> Result<(), Thrown> {
        let tag = Tag::new(name);
        self.current_tag = Some(tag);
        if tag != Tag::Property {
            return Ok(());
        }
        let name = attribute(attributes, "SV:NAME");
        if let Some(names) = self.parser.property_names
            && !names.iter().any(|wanted| wanted == name)
        {
            return Ok(());
        }
        // PHP reads the name "0" as no name.
        if name.is_empty() || name == "0" {
            self.property = None;
            return Ok(());
        }
        self.property = Some(Property {
            name: name.to_owned(),
            r#type: PropertyType::value_from_name(attribute(attributes, "SV:TYPE"))?,
            is_multi_valued: Value::from(attribute(attributes, "SV:MULTI-VALUED")).is_truthy(),
        });
        Ok(())
    }

    fn end(&mut self, name: &str) -> Result<(), Thrown> {
        self.current_tag = None;
        let Some(property) = &self.property else {
            return Ok(());
        };
        let tag = Tag::new(name);
        if tag == Tag::Value {
            let data = mem::take(&mut self.current_value_data);
            let value = self.parser.convert(property.r#type, &data)?;
            self.current_values.push(value);
        }
        if tag != Tag::Property {
            return Ok(());
        }
        // There can be a property without an element for its value. Then the
        // text of the property is the value.
        if self.current_values.is_empty() && !property.is_multi_valued {
            let data = mem::take(&mut self.current_prop_data);
            let value = self.parser.convert(property.r#type, &data)?;
            self.current_values.push(value);
        }

        let mut values = mem::take(&mut self.current_values);
        let value = if property.is_multi_valued {
            Value::Array(PhpArray::list(values))
        } else {
            values.swap_remove(0)
        };
        let type_name = format!(":{}", property.name);
        if property.r#type == PropertyType::BINARY {
            self.data.set(type_name, value);
        } else {
            self.data.set(property.name.as_str(), value);
            self.data.set(type_name, property.r#type);
        }
        self.current_value_data.clear();
        self.current_prop_data.clear();
        self.property = None;
        Ok(())
    }

    fn data(&mut self, data: &str) {
        if self.property.is_none() {
            return;
        }
        match self.current_tag {
            Some(Tag::Value) => self.current_value_data.push_str(data),
            Some(Tag::Property) => self.current_prop_data.push_str(data),
            _ => {}
        }
    }
}
