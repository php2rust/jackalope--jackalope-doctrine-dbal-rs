//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/XmlPropsRemover/XmlPropsRemover.php

use std::fmt::Write as _;
use std::mem;

use php2rs_compatibility_tools::value::Thrown;
use php2rs_phpcr_phpcr::PropertyType;

use crate::sax::{self, Attributes, Handler, attribute};

/// Removes properties from the XML in the column `props`.
#[derive(Debug)]
pub struct XmlPropsRemover<'a> {
    xml: &'a str,
    property_names: &'a [String],
}

/// What [`XmlPropsRemover::remove_props`] gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovedProps {
    /// The XML without the properties.
    pub xml: String,
    /// The names of the removed properties of the type `Reference`.
    pub references: Vec<String>,
    /// The names of the removed properties of the type `WeakReference`.
    pub weak_references: Vec<String>,
    /// The names of the removed properties of the type `Binary`.
    pub binaries: Vec<String>,
}

impl<'a> XmlPropsRemover<'a> {
    /// Removes the properties with these names.
    #[must_use]
    pub const fn new(xml: &'a str, property_names: &'a [String]) -> Self {
        Self {
            xml,
            property_names,
        }
    }

    /// The XML without the properties, and which references and binary
    /// properties are not there any more.
    ///
    /// # Errors
    ///
    /// The error for a type that does not exist.
    pub fn remove_props(&self) -> Result<RemovedProps, Thrown> {
        let mut state = State {
            property_names: self.property_names,
            skip_current_tag: false,
            new_start_tag: String::new(),
            removed: RemovedProps {
                xml: "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n".to_owned(),
                ..RemovedProps::default()
            },
        };
        sax::parse(self.xml, &mut state)?;
        state.removed.xml.push('\n');
        Ok(state.removed)
    }
}

struct State<'a> {
    property_names: &'a [String],
    skip_current_tag: bool,
    /// A start tag that is not in the XML yet, because it can become an
    /// empty-element tag.
    new_start_tag: String,
    removed: RemovedProps,
}

impl State<'_> {
    fn write_start_tag(&mut self) {
        let tag = mem::take(&mut self.new_start_tag);
        self.removed.xml.push_str(&tag);
    }
}

impl Handler for State<'_> {
    fn start(&mut self, name: &str, attributes: &Attributes) -> Result<(), Thrown> {
        if self.skip_current_tag {
            return Ok(());
        }
        if name == "SV:PROPERTY" {
            let property = attribute(attributes, "SV:NAME");
            if self.property_names.iter().any(|wanted| wanted == property) {
                self.skip_current_tag = true;
                let list = match PropertyType::value_from_name(attribute(attributes, "SV:TYPE"))? {
                    PropertyType::REFERENCE => &mut self.removed.references,
                    PropertyType::WEAKREFERENCE => &mut self.removed.weak_references,
                    PropertyType::BINARY => &mut self.removed.binaries,
                    _ => return Ok(()),
                };
                list.push(property.to_owned());
                return Ok(());
            }
        }

        let mut tag = format!("<{}", name.to_ascii_lowercase());
        for (key, value) in attributes {
            let value = escape(value).replace('"', "&quot;");
            // Writing to a `String` cannot fail.
            let _ = write!(tag, " {}=\"{value}\"", key.to_ascii_lowercase());
        }
        tag.push('>');
        self.write_start_tag();
        self.new_start_tag = tag;
        Ok(())
    }

    fn end(&mut self, name: &str) -> Result<(), Thrown> {
        if self.skip_current_tag {
            if name == "SV:PROPERTY" {
                self.skip_current_tag = false;
            }
            return Ok(());
        }
        if self.new_start_tag.is_empty() {
            // Writing to a `String` cannot fail.
            let _ = write!(self.removed.xml, "</{}>", name.to_ascii_lowercase());
        } else {
            self.new_start_tag.pop();
            self.new_start_tag.push_str("/>");
            self.write_start_tag();
        }
        Ok(())
    }

    fn data(&mut self, data: &str) {
        if self.skip_current_tag || data.is_empty() {
            return;
        }
        self.write_start_tag();
        self.removed.xml.push_str(&escape(data));
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
