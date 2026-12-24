//! The values of the scenarios: how they look as text, as `show()` of
//! `oracle/recorders/client.php` writes them, and the calls of their
//! methods.
//!
//! Upstream: none

use std::cell::Cell;
use std::sync::Arc;

use php2rs_compatibility_tools::value::datetime::DateTime;
use php2rs_compatibility_tools::value::numeric::var_export_float;
use php2rs_compatibility_tools::value::object::{StdClass, to_array};
use php2rs_compatibility_tools::value::stream::{Resource, stream_get_contents};
use php2rs_compatibility_tools::value::{Key, PhpArray, PhpString, Thrown, Value};
use php2rs_jackalope_jackalope::node_type::{ItemDefinitionData, NodeTypeData};
use php2rs_jackalope_jackalope::transport::TransportInterface;
use php2rs_jackalope_jackalope::{RawNode, RawValue, Repository, Session};
use php2rs_phpcr_phpcr::node_type::{
    ItemDefinitionInterface, NodeTypeDefinitionInterface, NodeTypeInterface,
    NodeTypeManagerInterface, NodeTypeTemplateInterface,
};
use php2rs_phpcr_phpcr::query::{
    Prefetch, QueryInterface, QueryManagerInterface, QueryResultInterface, RowInterface,
};
use php2rs_phpcr_phpcr::transaction::UserTransactionInterface;
use php2rs_phpcr_phpcr::{
    Filter, Item, ItemInterface, ItemVisitorInterface, Iter, NamespaceRegistryInterface,
    NodeInterface, OneOrMany, PropertyInterface, RepositoryInterface, SessionInterface,
    WorkspaceInterface, node_of, node_value, property_of,
};

thread_local! {
    /// The exception of a stream that `show()` read. In PHP, it stops the
    /// step.
    pub static FAILURE: Cell<Option<Thrown>> = const { Cell::new(None) };
}

/// The text of a value.
pub trait Show {
    fn show(&self) -> String;

    /// The text of a list of these values.
    fn show_list(list: &[Self]) -> String
    where
        Self: Sized,
    {
        let texts: Vec<_> = list.iter().map(Show::show).collect();
        format!("[{}]", texts.join(", "))
    }
}

/// The texts of arguments.
pub fn show_all(values: &[&dyn Show]) -> String {
    let texts: Vec<_> = values.iter().map(Show::show).collect();
    texts.join(", ")
}

impl<T: Show + ?Sized> Show for &T {
    fn show(&self) -> String {
        (**self).show()
    }
}

impl<T: Show> Show for [T] {
    fn show(&self) -> String {
        T::show_list(self)
    }
}

impl<T: Show> Show for Vec<T> {
    fn show(&self) -> String {
        T::show_list(self)
    }
}

/// An entry of an array with names as keys.
impl<T: Show> Show for (String, T) {
    fn show(&self) -> String {
        format!("{}: {}", self.0, self.1.show())
    }

    fn show_list(list: &[Self]) -> String {
        if list.is_empty() {
            return "[]".to_owned();
        }
        let texts: Vec<_> = list.iter().map(Show::show).collect();
        format!("{{{}}}", texts.join(", "))
    }
}

impl<T: Show> Show for Option<T> {
    fn show(&self) -> String {
        self.as_ref().map_or_else(|| "null".to_owned(), T::show)
    }
}

impl<T: Show> Show for OneOrMany<T> {
    fn show(&self) -> String {
        match self {
            Self::One(value) => value.show(),
            Self::Many(values) => values.show(),
        }
    }
}

impl Show for () {
    fn show(&self) -> String {
        "null".to_owned()
    }
}

impl Show for bool {
    fn show(&self) -> String {
        self.to_string()
    }
}

impl Show for i64 {
    fn show(&self) -> String {
        self.to_string()
    }
}

impl Show for f64 {
    fn show(&self) -> String {
        var_export_float(*self)
    }
}

impl Show for str {
    fn show(&self) -> String {
        serde_json::to_string(self).unwrap()
    }
}

impl Show for String {
    fn show(&self) -> String {
        self.as_str().show()
    }
}

impl Show for PhpString {
    fn show(&self) -> String {
        self.to_string_lossy().show()
    }
}

impl Show for Resource {
    fn show(&self) -> String {
        match stream_get_contents(self, None, 0) {
            Ok(bytes) => format!("Stream({})", bytes.unwrap().show()),
            Err(thrown) => {
                FAILURE.set(Some(thrown));
                String::new()
            }
        }
    }
}

fn key_text(key: &Key) -> String {
    match key {
        Key::Int(key) => key.to_string(),
        Key::Str(key) => key.to_string_lossy().into_owned(),
    }
}

impl Show for PhpArray {
    fn show(&self) -> String {
        if self.keys().all(|key| matches!(key, Key::Int(_))) {
            return self.values().cloned().collect::<Vec<_>>().show();
        }
        let entries = self.iter();
        entries
            .map(|(key, value)| (key_text(key), value.clone()))
            .collect::<Vec<_>>()
            .show()
    }
}

impl Show for Value {
    fn show(&self) -> String {
        if let Some(node) = node_of(self) {
            return node.show();
        }
        if let Some(property) = property_of(self) {
            return property.show();
        }
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(value) => value.show(),
            Self::Int(value) => value.show(),
            Self::Float(value) => value.show(),
            Self::String(value) => value.show(),
            Self::Array(value) => value.show(),
            Self::Resource(value) => value.show(),
            Self::Object(object) => {
                if object.downcast_ref::<StdClass>().is_some() {
                    return to_array(self).show();
                }
                let date = object.downcast_ref::<DateTime>().unwrap();
                format!("Date({})", date.format("Y-m-d\\TH:i:s.vP"))
            }
        }
    }
}

impl Show for RawValue {
    fn show(&self) -> String {
        match self {
            Self::Node(node) => node.show(),
            Self::Value(value) => value.show(),
        }
    }
}

impl Show for RawNode {
    fn show(&self) -> String {
        let entries = self.iter();
        entries
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<Vec<_>>()
            .show()
    }
}

/// The data of a node type in one line, as `show_node_type()` in PHP.
impl Show for NodeTypeData {
    fn show(&self) -> String {
        let flags = |flags: &[(bool, &str)]| -> Vec<String> {
            let flags = flags.iter().filter(|(flag, _)| *flag);
            flags.map(|&(_, name)| name.to_owned()).collect()
        };
        let item = |item: &ItemDefinitionData| {
            [
                (item.is_auto_created, "isAutoCreated"),
                (item.is_mandatory, "isMandatory"),
                (item.is_protected, "isProtected"),
            ]
        };
        let properties = self.declared_property_definitions.iter().map(|property| {
            let [created, mandatory, protected] = item(&property.item);
            let flags = flags(&[
                created,
                mandatory,
                protected,
                (property.is_multiple, "multiple"),
                (property.is_full_text_searchable, "fullTextSearchable"),
                (property.is_query_orderable, "queryOrderable"),
            ]);
            let texts = show_all(&[
                &property.item.name,
                &property.item.declaring_node_type,
                &property.item.on_parent_version,
                &property.required_type,
                &flags,
                &property.value_constraints,
                &property.available_query_operators,
                &property.default_values,
            ]);
            format!("[{texts}]")
        });
        let nodes = self.declared_node_definitions.iter().map(|node| {
            let [created, mandatory, protected] = item(&node.item);
            let siblings = (node.allows_same_name_siblings, "allowsSameNameSiblings");
            let texts = show_all(&[
                &node.item.name,
                &node.item.declaring_node_type,
                &node.item.on_parent_version,
                &flags(&[created, mandatory, protected, siblings]),
                &node.default_primary_type_name,
                &node.required_primary_type_names,
            ]);
            format!("[{texts}]")
        });
        let texts = show_all(&[
            &self.name,
            &flags(&[
                (self.is_abstract, "isAbstract"),
                (self.is_mixin, "isMixin"),
                (self.is_queryable, "isQueryable"),
                (self.has_orderable_child_nodes, "hasOrderableChildNodes"),
            ]),
            &self.primary_item_name,
            &self.declared_super_type_names,
        ]);
        let properties: Vec<_> = properties.collect();
        let nodes: Vec<_> = nodes.collect();
        format!("[{texts}] {} | {}", properties.join(" "), nodes.join(" "))
    }
}

fn item(class: &str, item: &dyn ItemInterface) -> String {
    let path = item.get_path();
    let path = path.unwrap_or_else(|thrown| format!("!{}", thrown.class));
    format!("{class}({path})")
}

macro_rules! show {
    ($($type:ty: |$value:ident| $text:expr;)*) => {
        $(impl Show for Arc<$type> {
            fn show(&self) -> String {
                let $value = self;
                $text
            }
        })*
    };
}

show! {
    dyn NodeInterface: |node| item("Node", node.as_ref());
    dyn PropertyInterface: |property| item("Property", property.as_ref());
    dyn NodeTypeInterface: |node_type| {
        format!("NodeType({})", node_type.get_name().unwrap_or_default())
    };
    dyn NodeTypeTemplateInterface: |node_type| {
        format!("NodeType({})", node_type.get_name().unwrap_or_default())
    };
    dyn QueryInterface: |query| format!("Query({})", query.get_statement().unwrap());
    dyn RowInterface: |row| format!("Row({})", row.get_values().unwrap().show());
}

impl Show for Item {
    fn show(&self) -> String {
        match self {
            Self::Node(node) => node.show(),
            Self::Property(property) => property.show(),
        }
    }
}

/// The text of a definition of a child node or of a property.
fn definition(definition: &dyn ItemDefinitionInterface) -> String {
    format!("Definition({})", definition.get_name().unwrap_or_default())
}

/// A text that is ready.
struct Ready(String);

impl Show for Ready {
    fn show(&self) -> String {
        self.0.clone()
    }
}

/// A variable of a scenario.
#[derive(Clone)]
pub enum Object {
    Repository(Arc<Repository>),
    Transport(Arc<dyn TransportInterface>),
    Session(Arc<Session>),
    Workspace(Arc<dyn WorkspaceInterface>),
    Node(Arc<dyn NodeInterface>),
    Property(Arc<dyn PropertyInterface>),
    Transactions(Arc<dyn UserTransactionInterface>),
    Queries(Arc<dyn QueryManagerInterface>),
    Query(Arc<dyn QueryInterface>),
    QueryResult(Arc<dyn QueryResultInterface>),
    Namespaces(Arc<dyn NamespaceRegistryInterface>),
    NodeTypes(Arc<dyn NodeTypeManagerInterface>),
    NodeType(Arc<dyn NodeTypeInterface>),
    Template(Arc<dyn NodeTypeTemplateInterface>),
    Stream(Resource),
    Text(String),
}

/// The answer of a call: its text, and the object for a variable.
pub struct Answer {
    pub text: String,
    pub object: Option<Object>,
}

type Called = Result<Answer, Thrown>;

#[expect(clippy::unnecessary_wraps, reason = "the end of each method")]
fn answer(value: &(impl Show + ?Sized)) -> Called {
    Ok(Answer {
        text: value.show(),
        object: None,
    })
}

#[expect(clippy::unnecessary_wraps, reason = "the end of each method")]
fn object(object: Object) -> Called {
    Ok(Answer {
        text: object.show(),
        object: Some(object),
    })
}

fn list<T: Show>(values: Iter<T>) -> Called {
    answer(&values.collect::<Result<Vec<_>, _>>()?)
}

impl Show for Object {
    fn show(&self) -> String {
        match self {
            Self::Node(value) => value.show(),
            Self::Property(value) => value.show(),
            Self::Query(value) => value.show(),
            Self::NodeType(value) => value.show(),
            Self::Template(value) => value.show(),
            Self::Stream(value) => value.show(),
            Self::Text(value) => value.show(),
            _ => "Object".to_owned(),
        }
    }
}

/// An argument of a call.
#[derive(Clone)]
pub enum Argument {
    Value(Value),
    Object(Object),
    List(Vec<Self>),
}

impl Argument {
    pub fn value(&self) -> Value {
        match self {
            Self::Value(value) => value.clone(),
            Self::Object(Object::Node(node)) => node_value(Arc::clone(node)),
            Self::Object(Object::Stream(stream)) => Value::Resource(stream.clone()),
            Self::Object(Object::Text(text)) => Value::from(text.as_str()),
            Self::Object(_) => panic!("no value of PHPCR"),
            Self::List(list) => Value::Array(PhpArray::list(list.iter().map(Self::value))),
        }
    }

    fn text(&self) -> Option<String> {
        match self.value() {
            Value::Null => None,
            Value::String(text) => Some(text.to_string_lossy().into_owned()),
            value => panic!("{value:?} is not a text"),
        }
    }

    fn texts(&self) -> Vec<String> {
        match self {
            Self::List(list) => list.iter().map(|text| text.text().unwrap()).collect(),
            _ => panic!("not a list"),
        }
    }

    fn filter(&self) -> Option<Filter> {
        match self {
            Self::List(_) => Some(Filter::Names(self.texts())),
            _ => self.text().map(Filter::Pattern),
        }
    }
}

/// The arguments of a call.
pub struct Arguments(pub Vec<Argument>);

impl Arguments {
    fn get(&self, index: usize) -> Option<&Argument> {
        self.0.get(index)
    }

    pub fn text(&self, index: usize) -> String {
        self.optional_text(index).unwrap()
    }

    pub fn optional_text(&self, index: usize) -> Option<String> {
        self.get(index).and_then(Argument::text)
    }

    pub fn texts(&self, index: usize) -> Vec<String> {
        self.0[index].texts()
    }

    pub fn value(&self, index: usize) -> Value {
        self.0[index].value()
    }

    pub fn optional_int(&self, index: usize) -> Option<i64> {
        self.get(index).and_then(|argument| match argument.value() {
            Value::Null => None,
            Value::Int(value) => Some(value),
            value => panic!("{value:?} is not a number"),
        })
    }

    pub fn int(&self, index: usize) -> i64 {
        self.optional_int(index).unwrap()
    }

    fn flag(&self, index: usize) -> bool {
        self.get(index)
            .is_some_and(|argument| match argument.value() {
                Value::Bool(value) => value,
                value => panic!("{value:?} is not a bool"),
            })
    }

    fn filter(&self, index: usize) -> Option<Filter> {
        self.get(index).and_then(Argument::filter)
    }

    fn object(&self, index: usize) -> &Object {
        match &self.0[index] {
            Argument::Object(object) => object,
            _ => panic!("not an object"),
        }
    }

    fn node(&self, index: usize) -> &Arc<dyn NodeInterface> {
        match self.object(index) {
            Object::Node(node) => node,
            _ => panic!("not a node"),
        }
    }

    fn stream(&self, index: usize) -> &Resource {
        match self.object(index) {
            Object::Stream(stream) => stream,
            _ => panic!("not a stream"),
        }
    }
}

/// `PathVisitor`: visits the items and lists their paths.
#[derive(Debug, Default)]
struct PathVisitor(Vec<String>);

impl ItemVisitorInterface for PathVisitor {
    fn visit(&mut self, item: &Item) -> Result<(), Thrown> {
        self.0.push(item.as_item().get_path()?);
        Ok(())
    }
}

/// Calls the method of the object that a step names.
pub fn call(target: &Object, method: &str, args: &Arguments) -> Called {
    match target {
        Object::Repository(target) => match method {
            "getDescriptorKeys" => answer(&target.get_descriptor_keys()?),
            "getDescriptor" => answer(&target.get_descriptor(&args.text(0))?),
            "isStandardDescriptor" => answer(&target.is_standard_descriptor(&args.text(0))?),
            _ => unknown(method),
        },
        Object::Transport(target) => transport(target.as_ref(), method, args),
        Object::Session(target) => session(target, method, args),
        Object::Workspace(target) => workspace(target.as_ref(), method, args),
        Object::Node(target) => node(target, method, args),
        Object::Property(target) => property(target, method, args),
        Object::Transactions(target) => match method {
            "inTransaction" => answer(&target.in_transaction()?),
            "begin" => answer(&target.begin()?),
            "commit" => answer(&target.commit()?),
            "rollback" => answer(&target.rollback()?),
            "setTransactionTimeout" => answer(&target.set_transaction_timeout(args.int(0))?),
            _ => unknown(method),
        },
        Object::Queries(target) => match method {
            "getSupportedQueryLanguages" => answer(&target.get_supported_query_languages()?),
            "createQuery" => object(Object::Query(
                target.create_query(&args.text(0), &args.text(1))?,
            )),
            "getQuery" => object(Object::Query(target.get_query(args.node(0))?)),
            _ => unknown(method),
        },
        Object::Query(target) => query(target.as_ref(), method, args),
        Object::QueryResult(target) => match method {
            "getColumnNames" => answer(&target.get_column_names()?),
            "getSelectorNames" => answer(&target.get_selector_names()?),
            "getNodes" if args.flag(0) => list(target.get_nodes(Prefetch::All)?),
            "getNodes" => list(target.get_nodes(Prefetch::None)?),
            "iterate" => list(target.get_iterator()?),
            _ => unknown(method),
        },
        Object::Namespaces(target) => match method {
            "getPrefixes" => answer(&target.get_prefixes()?),
            "getURIs" => answer(&target.get_uris()?),
            "getPrefix" => answer(&target.get_prefix(&args.text(0))?),
            "getURI" => answer(&target.get_uri(&args.text(0))?),
            "registerNamespace" => {
                answer(&target.register_namespace(&args.text(0), &args.text(1))?)
            }
            "unregisterNamespaceByURI" => {
                answer(&target.unregister_namespace_by_uri(&args.text(0))?)
            }
            "iterate" => list(target.get_iterator()?),
            _ => unknown(method),
        },
        Object::NodeTypes(target) => node_types(target.as_ref(), method, args),
        Object::NodeType(target) => node_type(target.as_ref(), method, args),
        Object::Template(target) => {
            match method {
                "setName" => target.set_name(&args.text(0)),
                "setMixin" => target.set_mixin(args.flag(0)),
                "setDeclaredSuperTypeNames" => {
                    target.set_declared_super_type_names(&args.texts(0));
                }
                _ => return unknown(method),
            }
            answer(&())
        }
        Object::Stream(stream) => {
            let bytes = stream_get_contents(stream, None, 0)?;
            answer(&bytes)
        }
        Object::Text(_) => unknown(method),
    }
}

fn unknown(method: &str) -> Called {
    panic!("the scenarios have no method {method}()")
}

fn session(target: &Arc<Session>, method: &str, args: &Arguments) -> Called {
    let path = || args.text(0);
    match method {
        "getRootNode" => object(Object::Node(target.get_root_node()?)),
        "getUserID" => answer(&target.get_user_id()?),
        "getAttributeNames" => answer(&target.get_attribute_names()?),
        "getAttribute" => answer(&target.get_attribute(&path())?),
        "isLive" => answer(&target.is_live()?),
        "hasPendingChanges" => answer(&target.has_pending_changes()?),
        "getNamespacePrefixes" => answer(&target.get_namespace_prefixes()?),
        "getNamespaceURI" => answer(&target.get_namespace_uri(&path())?),
        "getNamespacePrefix" => answer(&target.get_namespace_prefix(&path())?),
        "setNamespacePrefix" => answer(&target.set_namespace_prefix(&path(), &args.text(1))?),
        "getSessionOption" => answer(&target.get_session_option(&path())?),
        "setSessionOption" => answer(&target.set_session_option(&path(), &args.value(1))?),
        "hasPermission" => answer(&target.has_permission(&path(), &args.text(1))?),
        "checkPermission" => answer(&target.check_permission(&path(), &args.text(1))?),
        "getAccessControlManager" => target
            .get_access_control_manager()
            .and_then(|_| unknown(method)),
        "getRetentionManager" => target.get_retention_manager().and_then(|_| unknown(method)),
        "logout" => answer(&target.logout()?),
        "getNode" => object(Object::Node(
            target.get_node(&path(), args.optional_int(1).unwrap_or(-1))?,
        )),
        "getItem" => answer(&target.get_item(&path())?),
        "getNodes" => list(target.get_nodes(&args.texts(0))?),
        "getProperty" => object(Object::Property(target.get_property(&path())?)),
        "getProperties" => list(target.get_properties(&args.texts(0))?),
        "itemExists" => answer(&target.item_exists(&path())?),
        "nodeExists" => answer(&target.node_exists(&path())?),
        "propertyExists" => answer(&target.property_exists(&path())?),
        "getNodeByIdentifier" => answer(&target.get_node_by_identifier(&path())?),
        "getNodesByIdentifier" => list(target.get_nodes_by_identifier(&args.texts(0))?),
        "move" => answer(&target.r#move(&path(), &args.text(1))?),
        "removeItem" => answer(&target.remove_item(&path())?),
        "save" => answer(&target.save()?),
        "refresh" => answer(&target.refresh(args.flag(0))?),
        "exportSystemView" => answer(&target.export_system_view(
            &path(),
            args.stream(1),
            args.flag(2),
            args.flag(3),
        )?),
        "exportDocumentView" => answer(&target.export_document_view(
            &path(),
            args.stream(1),
            args.flag(2),
            args.flag(3),
        )?),
        "importXML" => answer(&target.import_xml(&path(), &args.text(1), args.int(2))?),
        _ => unknown(method),
    }
}

fn workspace(target: &dyn WorkspaceInterface, method: &str, args: &Arguments) -> Called {
    match method {
        "getName" => answer(&target.get_name()?),
        "getAccessibleWorkspaceNames" => answer(&target.get_accessible_workspace_names()?),
        "copy" => answer(&target.copy(
            &args.text(0),
            &args.text(1),
            args.optional_text(2).as_deref(),
        )?),
        "move" => answer(&target.r#move(&args.text(0), &args.text(1))?),
        "removeItem" => answer(&target.remove_item(&args.text(0))?),
        "cloneFrom" => {
            answer(&target.clone_from(&args.text(0), &args.text(1), &args.text(2), args.flag(3))?)
        }
        "createWorkspace" => {
            answer(&target.create_workspace(&args.text(0), args.optional_text(1).as_deref())?)
        }
        "deleteWorkspace" => answer(&target.delete_workspace(&args.text(0))?),
        "importXML" => answer(&target.import_xml(&args.text(0), &args.text(1), args.int(2))?),
        "getRepositoryManager" => target
            .get_repository_manager()
            .and_then(|_| unknown(method)),
        "getNamespaceRegistry" => object(Object::Namespaces(target.get_namespace_registry()?)),
        "getNodeTypeManager" => object(Object::NodeTypes(target.get_node_type_manager()?)),
        "getTransactionManager" => object(Object::Transactions(target.get_transaction_manager()?)),
        "getQueryManager" => object(Object::Queries(target.get_query_manager()?)),
        _ => unknown(method),
    }
}

fn transport(target: &dyn TransportInterface, method: &str, args: &Arguments) -> Called {
    let path = || args.text(0);
    let name = args.optional_text(1);
    match method {
        "getRepositoryDescriptors" => answer(&target.get_repository_descriptors()?),
        "getNamespaces" => answer(&target.get_namespaces()?),
        "getNode" => answer(&target.get_node(&path())?),
        "getNodes" => answer(&target.get_nodes(&args.texts(0))?),
        "getNodesByIdentifier" => answer(&target.get_nodes_by_identifier(&args.texts(0))?),
        "getNodeByIdentifier" => answer(&target.get_node_by_identifier(&path())?),
        "getNodePathForIdentifier" => {
            answer(&target.get_node_path_for_identifier(&path(), name.as_deref())?)
        }
        "getProperty" => answer(&target.get_property(&path())?),
        "getBinaryStream" => answer(&target.get_binary_stream(&path())?),
        "getReferences" => answer(&target.get_references(&path(), name.as_deref())?),
        "getWeakReferences" => answer(&target.get_weak_references(&path(), name.as_deref())?),
        "getNodeTypes" => answer(&target.get_node_types(&args.texts(0))?),
        "setFetchDepth" => {
            target.set_fetch_depth(args.int(0));
            answer(&())
        }
        "getFetchDepth" => answer(&target.get_fetch_depth()),
        "getAutoLastModified" => answer(&target.get_auto_last_modified()),
        _ => unknown(method),
    }
}

/// The methods of a node and of a property.
fn item_method(target: &dyn ItemInterface, method: &str, args: &Arguments) -> Called {
    match method {
        "getPath" => answer(&target.get_path()?),
        "getName" => answer(&target.get_name()?),
        "getDepth" => answer(&target.get_depth()?),
        "getParent" => answer(&target.get_parent()?),
        "getAncestor" => answer(&target.get_ancestor(args.int(0))?),
        "isNode" => answer(&target.is_node()),
        "isNew" => answer(&target.is_new()?),
        "isModified" => answer(&target.is_modified()?),
        "isSame" => answer(&target.is_same(&Item::Node(Arc::clone(args.node(0))))?),
        "accept" => {
            let mut visitor = PathVisitor::default();
            target.accept(&mut visitor)?;
            answer(&visitor.0)
        }
        "revert" => answer(&target.revert()?),
        "remove" => answer(&target.remove()?),
        _ => unknown(method),
    }
}

fn node(target: &Arc<dyn NodeInterface>, method: &str, args: &Arguments) -> Called {
    let name = args.0.first().and_then(|argument| match argument {
        Argument::List(_) | Argument::Object(Object::Node(_)) => None,
        argument => match argument.value() {
            Value::String(text) => Some(text.to_string_lossy().into_owned()),
            _ => None,
        },
    });
    let text = || name.clone().unwrap();
    match method {
        "addNode" => object(Object::Node(
            target.add_node(&text(), args.optional_text(1).as_deref())?,
        )),
        "addNodeAutoNamed" => object(Object::Node(
            target.add_node_auto_named(name.as_deref(), args.optional_text(1).as_deref())?,
        )),
        "setProperty" => {
            let value = args.value(1);
            let property = target.set_property(&text(), &value, args.optional_int(2))?;
            if value == Value::Null {
                return answer(&());
            }
            object(Object::Property(property))
        }
        "getIndex" => answer(&target.get_index()?),
        "getIdentifier" => object(Object::Text(target.get_identifier()?)),
        "getPrimaryNodeType" => answer(&target.get_primary_node_type()?),
        "getMixinNodeTypes" => answer(&target.get_mixin_node_types()?),
        "isNodeType" => answer(&target.is_node_type(&text())?),
        "hasNodes" => answer(&target.has_nodes()?),
        "hasNode" => answer(&target.has_node(&text())?),
        "hasProperties" => answer(&target.has_properties()?),
        "hasProperty" => answer(&target.has_property(&text())?),
        "getNode" => object(Object::Node(target.get_node(&text())?)),
        "getNodes" => list(target.get_nodes(args.filter(0).as_ref(), args.filter(1).as_ref())?),
        "getNodeNames" => {
            list(target.get_node_names(args.filter(0).as_ref(), args.filter(1).as_ref())?)
        }
        "getProperty" => object(Object::Property(target.get_property(&text())?)),
        "getPropertyValue" => answer(&target.get_property_value(&text(), args.optional_int(1))?),
        "getPropertyValueWithDefault" => {
            answer(&target.get_property_value_with_default(&text(), &args.value(1))?)
        }
        "getProperties" => list(target.get_properties(args.filter(0).as_ref())?),
        "getPropertiesValues" => {
            let dereference = args.0.len() < 2 || args.flag(1);
            answer(&target.get_properties_values(args.filter(0).as_ref(), dereference)?)
        }
        "getPrimaryItem" => answer(&target.get_primary_item()?),
        "getDefinition" => answer(&Ready(definition(target.get_definition()?.as_ref()))),
        "getSharedSet" => list(target.get_shared_set()?),
        "removeShare" => answer(&target.remove_share()?),
        "removeSharedSet" => answer(&target.remove_shared_set()?),
        "followLifecycleTransition" => answer(&target.follow_lifecycle_transition(&text())?),
        "getAllowedLifecycleTransitions" => answer(&target.get_allowed_lifecycle_transitions()?),
        "getCorrespondingNodePath" => answer(&target.get_corresponding_node_path(&text())?),
        "update" => answer(&target.update(&text())?),
        "isLocked" => answer(&target.is_locked()?),
        "isCheckedOut" => answer(&target.is_checked_out()?),
        "iterate" => list(target.get_iterator()?),
        "getReferences" => list(target.get_references(name.as_deref())?),
        "getWeakReferences" => list(target.get_weak_references(name.as_deref())?),
        "canAddMixin" => answer(&target.can_add_mixin(&text())?),
        "addMixin" => answer(&target.add_mixin(&text())?),
        "removeMixin" => answer(&target.remove_mixin(&text())?),
        "setMixins" => answer(&target.set_mixins(&args.texts(0))?),
        "setPrimaryType" => answer(&target.set_primary_type(&text())?),
        "orderBefore" => answer(&target.order_before(&text(), args.optional_text(1).as_deref())?),
        "rename" => answer(&target.rename(&text())?),
        _ => item_method(target.as_ref(), method, args),
    }
}

fn property(target: &Arc<dyn PropertyInterface>, method: &str, args: &Arguments) -> Called {
    match method {
        "getType" => answer(&target.get_type()?),
        "isMultiple" => answer(&target.is_multiple()?),
        "getValue" => answer(&target.get_value()?),
        "getString" => answer(&target.get_string()?),
        "getLong" => answer(&target.get_long()?),
        "getDouble" => answer(&target.get_double()?),
        "getDecimal" => answer(&target.get_decimal()?),
        "getBoolean" => answer(&target.get_boolean()?),
        "getDate" => answer(&target.get_date()?),
        "getBinary" => answer(&target.get_binary()?),
        "getNode" => answer(&target.get_node()?),
        "getProperty" => answer(&target.get_property()?),
        "getLength" => answer(&target.get_length()?),
        "getDefinition" => answer(&Ready(definition(target.get_definition()?.as_ref()))),
        "iterate" => list(target.get_iterator()?),
        "setValue" => answer(&target.set_value(&args.value(0), args.optional_int(1))?),
        "addValue" => answer(&target.add_value(&args.value(0))?),
        _ => item_method(target.as_ref(), method, args),
    }
}

fn query(target: &dyn QueryInterface, method: &str, args: &Arguments) -> Called {
    match method {
        "getStatement" => answer(&target.get_statement()?),
        "getLanguage" => answer(&target.get_language()?),
        "getStoredQueryPath" => answer(&target.get_stored_query_path()?),
        "setLimit" => answer(&target.set_limit(args.int(0))?),
        "setOffset" => answer(&target.set_offset(args.int(0))?),
        "bindValue" => answer(&target.bind_value(&args.text(0), &args.value(1))?),
        "getBindVariableNames" => answer(&target.get_bind_variable_names()?),
        "storeAsNode" => answer(&target.store_as_node(&args.text(0))?),
        "cancel" => answer(&target.cancel()?),
        "execute" => object(Object::QueryResult(target.execute()?)),
        _ => unknown(method),
    }
}

fn node_types(target: &dyn NodeTypeManagerInterface, method: &str, args: &Arguments) -> Called {
    let template = |argument: &Argument| -> Arc<dyn NodeTypeDefinitionInterface> {
        match argument {
            Argument::Object(Object::Template(template)) => Arc::clone(template) as _,
            _ => panic!("not a template"),
        }
    };
    match method {
        "hasNodeType" => answer(&target.has_node_type(&args.text(0))?),
        "getNodeType" => object(Object::NodeType(target.get_node_type(&args.text(0))?)),
        "createNodeTypeTemplate" => {
            object(Object::Template(target.create_node_type_template(None)?))
        }
        "registerNodeType" => {
            answer(&target.register_node_type(&template(&args.0[0]), args.flag(1))?)
        }
        "registerNodeTypes" => {
            let Argument::List(types) = &args.0[0] else {
                panic!("not a list");
            };
            let types: Vec<_> = types.iter().map(template).collect();
            list(target.register_node_types(&types, args.flag(1))?)
        }
        "registerNodeTypesCnd" => {
            list(target.register_node_types_cnd(&args.text(0), args.flag(1))?)
        }
        "unregisterNodeType" => answer(&target.unregister_node_type(&args.text(0))?),
        "unregisterNodeTypes" => answer(&target.unregister_node_types(&args.texts(0))?),
        _ => unknown(method),
    }
}

fn node_type(target: &dyn NodeTypeInterface, method: &str, args: &Arguments) -> Called {
    match method {
        "isMixin" => answer(&target.is_mixin()),
        "getSupertypes" => answer(&target.get_supertypes()?),
        "isNodeType" => answer(&target.is_node_type(&args.text(0))?),
        "canAddChildNode" => {
            answer(&target.can_add_child_node(&args.text(0), args.optional_text(1).as_deref())?)
        }
        "canRemoveNode" => answer(&target.can_remove_node(&args.text(0))?),
        "canRemoveProperty" => answer(&target.can_remove_property(&args.text(0))?),
        "canSetProperty" => answer(&target.can_set_property(&args.text(0), &args.value(1))?),
        "getPropertyDefinitions" => {
            let definitions = target.get_property_definitions()?;
            let texts = definitions
                .iter()
                .map(|item| Ready(definition(item.as_ref())));
            answer(&texts.collect::<Vec<_>>())
        }
        "getChildNodeDefinitions" => {
            let definitions = target.get_child_node_definitions()?;
            let texts = definitions
                .iter()
                .map(|item| Ready(definition(item.as_ref())));
            answer(&texts.collect::<Vec<_>>())
        }
        _ => unknown(method),
    }
}
