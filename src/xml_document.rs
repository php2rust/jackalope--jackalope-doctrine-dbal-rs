//! The parts of PHP's `DOMDocument` that the transport uses: build, read,
//! change and write a document, and read it with `XPath`.
//!
//! Upstream: none

use std::fmt::Write as _;
use std::mem;

use php_dom_xpath::{AttributeNode, NodeId, NodeType, QName, Tree};
use php2rs_phpcr_phpcr::namespace_registry_interface::NAMESPACE_XML;
use quick_xml::Reader;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesStart, Event};

use crate::sax;

/// A document as a list of nodes. A node that has no parent is not in the
/// document any more.
#[derive(Debug, Clone)]
pub struct XmlDocument {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone)]
struct Node {
    data: Content,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
}

#[derive(Debug, Clone)]
enum Content {
    Document,
    Element {
        name: String,
        /// The declared namespaces: prefix and URI.
        namespaces: Vec<(String, String)>,
        attributes: Vec<(String, String)>,
    },
    Text(String),
    CData(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
}

impl Default for XmlDocument {
    fn default() -> Self {
        Self {
            nodes: vec![Node {
                data: Content::Document,
                parent: None,
                children: Vec::new(),
            }],
        }
    }
}

impl XmlDocument {
    /// The document node.
    pub const DOCUMENT: NodeId = 0;

    /// `loadXML()`; `None` for a document with a fault.
    pub fn parse(xml: &str) -> Option<Self> {
        let mut reader = Reader::from_str(xml);
        let mut document = Self::default();
        let mut parent = Self::DOCUMENT;
        loop {
            match reader.read_event().ok()? {
                Event::Start(element) => parent = document.add_tag(parent, &element)?,
                Event::Empty(element) => {
                    document.add_tag(parent, &element)?;
                }
                Event::End(_) => parent = document.nodes[parent].parent?,
                Event::Text(text) => document.append_text(parent, &sax::line_ends(&text)),
                Event::CData(text) => {
                    document.add(parent, Content::CData(sax::line_ends(&text)));
                }
                Event::GeneralRef(reference) => {
                    let text = match reference.resolve_char_ref().ok()? {
                        Some(character) => character.to_string(),
                        None => resolve_xml_entity(&reference)?.to_owned(),
                    };
                    document.append_text(parent, &text);
                }
                Event::Comment(text) => {
                    document.add(parent, Content::Comment(sax::line_ends(&text)));
                }
                Event::PI(instruction) => {
                    let data = Content::ProcessingInstruction {
                        target: instruction.target().to_owned(),
                        data: instruction.content().trim_start().to_owned(),
                    };
                    document.add(parent, data);
                }
                Event::Eof => break,
                Event::Decl(_) | Event::DocType(_) => {}
            }
        }
        let has_element = document.document_element().is_some();
        (parent == Self::DOCUMENT && has_element).then_some(document)
    }

    fn add_tag(&mut self, parent: NodeId, element: &BytesStart<'_>) -> Option<NodeId> {
        let id = self.add_element(parent, element.name().as_ref());
        for (name, value) in sax::attributes(element)? {
            self.set_attribute(id, &name, &value);
        }
        Some(id)
    }

    fn add(&mut self, parent: NodeId, data: Content) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node {
            data,
            parent: Some(parent),
            children: Vec::new(),
        });
        self.nodes[parent].children.push(id);
        id
    }

    /// Adds an element at the end of the children of `parent`.
    pub fn add_element(&mut self, parent: NodeId, name: &str) -> NodeId {
        self.add(
            parent,
            Content::Element {
                name: name.to_owned(),
                namespaces: Vec::new(),
                attributes: Vec::new(),
            },
        )
    }

    /// Adds text at the end of the children of `parent`. Outside the
    /// document element there is no text.
    pub fn append_text(&mut self, parent: NodeId, text: &str) {
        if parent == Self::DOCUMENT {
            return;
        }
        if let Some(&last) = self.nodes[parent].children.last()
            && let Content::Text(data) = &mut self.nodes[last].data
        {
            data.push_str(text);
        } else {
            self.add(parent, Content::Text(text.to_owned()));
        }
    }

    /// `setAttribute()`; `xmlns:…` declares a namespace.
    pub fn set_attribute(&mut self, element: NodeId, name: &str, value: &str) {
        let Content::Element {
            namespaces,
            attributes,
            ..
        } = &mut self.nodes[element].data
        else {
            return;
        };
        let (list, name) = match name.strip_prefix("xmlns:") {
            Some(prefix) => (namespaces, prefix),
            None if name == "xmlns" => (namespaces, ""),
            None => (attributes, name),
        };
        if let Some((_, old)) = list.iter_mut().find(|(key, _)| key == name) {
            value.clone_into(old);
        } else {
            list.push((name.to_owned(), value.to_owned()));
        }
    }

    /// `getAttribute()`: empty for an attribute that does not exist.
    pub fn attribute(&self, element: NodeId, name: &str) -> &str {
        let Content::Element { attributes, .. } = &self.nodes[element].data else {
            return "";
        };
        attributes
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value)
    }

    /// `$document->documentElement`.
    fn document_element(&self) -> Option<NodeId> {
        self.nodes[Self::DOCUMENT]
            .children
            .iter()
            .copied()
            .find(|&id| self.node_type(id) == NodeType::Element)
    }

    /// The elements with this name below the document, in document order.
    pub fn elements(&self, name: &str) -> Vec<NodeId> {
        let mut found = Vec::new();
        self.collect(Self::DOCUMENT, name, &mut found);
        found
    }

    fn collect(&self, parent: NodeId, name: &str, found: &mut Vec<NodeId>) {
        for &child in &self.nodes[parent].children {
            if self.is_element(child, name) {
                found.push(child);
            }
            self.collect(child, name, found);
        }
    }

    /// The child elements with this name.
    pub fn child_elements(&self, parent: NodeId, name: &str) -> impl Iterator<Item = NodeId> {
        self.nodes[parent]
            .children
            .iter()
            .copied()
            .filter(move |&child| self.is_element(child, name))
    }

    fn is_element(&self, id: NodeId, expected: &str) -> bool {
        matches!(&self.nodes[id].data, Content::Element { name, .. } if name == expected)
    }

    /// `$element->nodeValue`, `$node->textContent`: the text of the node and
    /// all its children.
    pub fn text_content(&self, id: NodeId) -> String {
        let node = &self.nodes[id];
        match &node.data {
            Content::Text(text) | Content::CData(text) | Content::Comment(text) => text.clone(),
            Content::ProcessingInstruction { data, .. } => data.clone(),
            Content::Document | Content::Element { .. } => node
                .children
                .iter()
                .filter(|&&child| {
                    !matches!(
                        self.nodes[child].data,
                        Content::Comment(_) | Content::ProcessingInstruction { .. }
                    )
                })
                .map(|&child| self.text_content(child))
                .collect(),
        }
    }

    /// `$element->nodeValue = $text`: replaces all children.
    pub fn set_text_content(&mut self, element: NodeId, text: &str) {
        for child in mem::take(&mut self.nodes[element].children) {
            self.nodes[child].parent = None;
        }
        self.append_text(element, text);
    }

    /// `saveXML()`.
    pub fn save_xml(&self) -> String {
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        for &child in &self.nodes[Self::DOCUMENT].children {
            self.save_node(child, &mut xml);
            xml.push('\n');
        }
        xml
    }

    fn save_node(&self, id: NodeId, xml: &mut String) {
        let node = &self.nodes[id];
        // Writing to a `String` cannot fail.
        let _ = match &node.data {
            Content::Document => Ok(()),
            Content::Text(text) => write!(xml, "{}", escape_text(text)),
            Content::CData(text) => write!(xml, "<![CDATA[{text}]]>"),
            Content::Comment(text) => write!(xml, "<!--{text}-->"),
            Content::ProcessingInstruction { target, data } if data.is_empty() => {
                write!(xml, "<?{target}?>")
            }
            Content::ProcessingInstruction { target, data } => write!(xml, "<?{target} {data}?>"),
            Content::Element {
                name,
                namespaces,
                attributes,
            } => {
                let _ = write!(xml, "<{name}");
                for (prefix, uri) in namespaces {
                    let colon = if prefix.is_empty() { "" } else { ":" };
                    let _ = write!(xml, " xmlns{colon}{prefix}=\"{}\"", escape_attribute(uri));
                }
                for (name, value) in attributes {
                    let _ = write!(xml, " {name}=\"{}\"", escape_attribute(value));
                }
                if node.children.is_empty() {
                    write!(xml, "/>")
                } else {
                    xml.push('>');
                    for &child in &node.children {
                        self.save_node(child, xml);
                    }
                    write!(xml, "</{name}>")
                }
            }
        };
    }

    /// The URI of a prefix at this element.
    fn namespace(&self, element: NodeId, prefix: &str) -> Option<String> {
        if prefix == "xml" {
            return Some(NAMESPACE_XML.to_owned());
        }
        let mut current = Some(element);
        while let Some(id) = current {
            if let Content::Element { namespaces, .. } = &self.nodes[id].data
                && let Some((_, uri)) = namespaces.iter().find(|(key, _)| key == prefix)
            {
                return (!uri.is_empty()).then(|| uri.clone());
            }
            current = self.nodes[id].parent;
        }
        None
    }

    fn qualified_name(&self, element: NodeId, name: &str, is_attribute: bool) -> QName {
        // A prefix without a declaration is a part of the name.
        if let Some((prefix, local)) = name.split_once(':')
            && let Some(namespace) = self.namespace(element, prefix)
        {
            return QName {
                local: local.to_owned(),
                prefix: Some(prefix.to_owned()),
                namespace: Some(namespace),
            };
        }
        QName {
            local: name.to_owned(),
            prefix: None,
            namespace: if is_attribute {
                None
            } else {
                self.namespace(element, "")
            },
        }
    }
}

impl Tree for XmlDocument {
    fn root(&self) -> NodeId {
        Self::DOCUMENT
    }

    fn node_type(&self, node: NodeId) -> NodeType {
        match self.nodes[node].data {
            Content::Document => NodeType::Document,
            Content::Element { .. } => NodeType::Element,
            Content::Text(_) => NodeType::Text,
            Content::CData(_) => NodeType::Cdata,
            Content::Comment(_) => NodeType::Comment,
            Content::ProcessingInstruction { .. } => NodeType::ProcessingInstruction,
        }
    }

    fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.nodes[node].parent
    }

    fn children(&self, node: NodeId) -> &[NodeId] {
        &self.nodes[node].children
    }

    fn element_name(&self, node: NodeId) -> Option<QName> {
        match &self.nodes[node].data {
            Content::Element { name, .. } => Some(self.qualified_name(node, name, false)),
            _ => None,
        }
    }

    fn attributes(&self, node: NodeId) -> Vec<AttributeNode> {
        match &self.nodes[node].data {
            Content::Element { attributes, .. } => attributes
                .iter()
                .map(|(name, value)| AttributeNode {
                    name: self.qualified_name(node, name, true),
                    value: value.clone(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn namespaces(&self, node: NodeId) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = Vec::new();
        let mut current = Some(node);
        while let Some(id) = current {
            if let Content::Element { namespaces, .. } = &self.nodes[id].data {
                for (prefix, uri) in namespaces {
                    if !found.iter().any(|(known, _)| known == prefix) {
                        found.push((prefix.clone(), uri.clone()));
                    }
                }
            }
            current = self.nodes[id].parent;
        }
        found.retain(|(_, uri)| !uri.is_empty());
        found.push(("xml".to_owned(), NAMESPACE_XML.to_owned()));
        found
    }

    fn character_data(&self, node: NodeId) -> String {
        self.text_content(node)
    }

    fn pi_target(&self, node: NodeId) -> String {
        match &self.nodes[node].data {
            Content::ProcessingInstruction { target, .. } => target.clone(),
            _ => String::new(),
        }
    }
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;")
}

fn escape_attribute(value: &str) -> String {
    escape_text(value)
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\t', "&#9;")
}
