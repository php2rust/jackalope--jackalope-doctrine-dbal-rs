//! PHP's `xml_parse()` with the handlers for elements and text.
//!
//! Upstream: none

use php2rs_compatibility_tools::value::Thrown;
use quick_xml::Reader;
use quick_xml::escape::{resolve_xml_entity, unescape};
use quick_xml::events::{BytesStart, Event};

/// The attributes of an element: the names in upper case, and the values.
pub type Attributes = [(String, String)];

/// What `xml_set_element_handler()` and `xml_set_character_data_handler()`
/// get.
pub trait Handler {
    /// The start of an element, with its name in upper case.
    fn start(&mut self, name: &str, attributes: &Attributes) -> Result<(), Thrown>;

    /// The end of an element, with its name in upper case.
    fn end(&mut self, name: &str) -> Result<(), Thrown>;

    /// Text, in one or more parts.
    fn data(&mut self, data: &str);
}

/// The value of the attribute; empty when the element does not have it.
pub fn attribute<'a>(attributes: &'a Attributes, name: &str) -> &'a str {
    attributes
        .iter()
        .find(|(key, _)| key == name)
        .map_or("", |(_, value)| value)
}

/// Reads the document and calls the handler.
///
/// As in PHP, it stops without an error at the first fault of the XML.
pub fn parse(xml: &str, handler: &mut impl Handler) -> Result<(), Thrown> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0_usize;
    loop {
        let Ok(event) = reader.read_event() else {
            return Ok(());
        };
        match event {
            Event::Start(element) => {
                let Some(name) = start(&element, handler)? else {
                    return Ok(());
                };
                drop(name);
                depth += 1;
            }
            Event::Empty(element) => {
                let Some(name) = start(&element, handler)? else {
                    return Ok(());
                };
                handler.end(&name)?;
            }
            Event::End(element) => {
                handler.end(&upper(element.name().as_ref()))?;
                depth -= 1;
            }
            // There is only space outside the document element.
            Event::Text(text) if depth > 0 => handler.data(&line_ends(&text)),
            Event::CData(text) if depth > 0 => handler.data(&line_ends(&text)),
            Event::GeneralRef(reference) => {
                let character = match reference.resolve_char_ref() {
                    Ok(Some(character)) => Some(character.to_string()),
                    Ok(None) => resolve_xml_entity(&reference).map(str::to_owned),
                    Err(_) => None,
                };
                let Some(text) = character else {
                    return Ok(());
                };
                handler.data(&text);
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// Calls the handler for a start tag and gives the name; `None` for a fault
/// in an attribute.
fn start(element: &BytesStart<'_>, handler: &mut impl Handler) -> Result<Option<String>, Thrown> {
    let Some(attributes) = attributes(element) else {
        return Ok(None);
    };
    let attributes: Vec<_> = attributes
        .into_iter()
        .map(|(name, value)| (upper(&name), value))
        .collect();
    let name = upper(element.name().as_ref());
    handler.start(&name, &attributes)?;
    Ok(Some(name))
}

/// The attributes of a start tag in their order; `None` for a fault.
pub fn attributes(element: &BytesStart<'_>) -> Option<Vec<(String, String)>> {
    element
        .attributes()
        .map(|attribute| {
            let attribute = attribute.ok()?;
            // Tabs and line ends become spaces; their references do not.
            let value = attribute.value.replace("\r\n", " ");
            let value = value.replace(['\t', '\n', '\r'], " ");
            Some((
                attribute.key.as_ref().to_owned(),
                unescape(&value).ok()?.into_owned(),
            ))
        })
        .collect()
}

/// XML has only the line end `\n`.
pub fn line_ends(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn upper(name: &str) -> String {
    name.to_ascii_uppercase()
}
