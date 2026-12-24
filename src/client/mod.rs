//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

mod namespaces;
mod node_types;
mod properties;
mod query;
mod reading;
mod references;
mod workspaces;
mod writing;

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::stream::Resource;
use php2rs_compatibility_tools::value::{Key, PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::Connection;
use php2rs_jackalope_jackalope::node_type::{NodeTypeData, NodeTypeManager};
use php2rs_jackalope_jackalope::query::{Query, RawRow};
use php2rs_jackalope_jackalope::transport::{
    AddNodeOperation, BaseTransport, MoveNodeOperation, NodeTypeManagementInterface,
    QueryInterface, RemoveNodeOperation, RemovePropertyOperation, TransactionInterface,
    TransportInterface, WorkspaceManagementInterface, WritingInterface,
};
use php2rs_jackalope_jackalope::{FactoryInterface, Node, NotImplementedException, RawNode};
use php2rs_phpcr_phpcr::node_type::NodeTypeDefinitionInterface;
use php2rs_phpcr_phpcr::poison::IgnorePoison;
use php2rs_phpcr_phpcr::{CredentialsInterface, ExceptionClass, OneOrMany, SimpleCredentials};
use php2rs_phpcr_phpcr_utils::{UUIDHelper, ValueConverter};
use references::{DeletedNodes, References};

use crate::database::{Database, wait};
#[cfg(feature = "pdo_sqlite")]
use crate::sqlite_functions;
use crate::support::{Platform, text};

/// Makes the identifiers of new nodes.
#[derive(Clone)]
pub struct UuidGenerator(Arc<dyn Fn() -> String + Send + Sync>);

impl UuidGenerator {
    /// The generator that calls `generate`.
    pub fn new(generate: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self(Arc::new(generate))
    }
}

impl Default for UuidGenerator {
    fn default() -> Self {
        Self::new(UUIDHelper::generate_uuid)
    }
}

impl fmt::Debug for UuidGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Closure")
    }
}

/// The methods that [`Client`] and [`CachedClient`](crate::CachedClient) have
/// and that are not in the interfaces of Jackalope.
pub trait DbalClient: WritingInterface {
    /// The connection, ready for use: a connection to SQLite has the
    /// functions that the queries need.
    ///
    /// # Errors
    ///
    /// The errors of the connection, or the error after a logout.
    fn get_connection(&self) -> Result<Arc<Connection>, Thrown>;

    /// Replaces the generator of the identifiers.
    fn set_uuid_generator(&self, generator: UuidGenerator);

    /// Whether the login looks for the workspace in the database. Without
    /// this check, the first operation makes the login.
    fn set_check_login_on_server(&self, check: bool);

    /// Sets the collation with which MySQL compares paths. Without it, the
    /// client takes the collation from the parameters of the connection.
    fn set_case_sensitive_encoding(&self, encoding: &str);
}

/// The data of the client that changes.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the independent flags of upstream"
)]
struct State {
    connection: Option<Arc<Connection>>,
    is_connection_initialized: bool,
    uuid_generator: UuidGenerator,
    is_logged_in: bool,
    check_login_on_server: bool,
    credentials: Option<Arc<dyn CredentialsInterface>>,
    workspace_name: Option<String>,
    /// The identifiers of the nodes by path.
    node_identifiers: IndexMap<String, String>,
    /// Those of the sessions that use this transport, the last one at the end.
    /// PHP keeps the last one only, and keeps it alive.
    node_type_managers: Vec<Weak<NodeTypeManager>>,
    is_in_transaction: bool,
    namespaces: Option<IndexMap<String, String>>,
    /// The namespaces before the transaction.
    original_namespaces: Option<IndexMap<String, String>>,
    /// The references to save, by the id of the node.
    references_to_update: References,
    /// The paths of the deleted nodes by id.
    references_to_delete: DeletedNodes,
    /// The user and the setting that the first operation found.
    node_processor: Option<(Option<String>, bool)>,
    case_sensitive_encoding: Option<String>,
}

/// The transport that keeps the nodes in a database.
#[derive(Debug)]
pub struct Client {
    base: BaseTransport,
    factory: Arc<dyn FactoryInterface>,
    value_converter: ValueConverter,
    state: Mutex<State>,
}

/// The methods that the client calls on itself and that a class which extends
/// it replaces.
pub trait Overrides {
    fn workspace_exists(&self, workspace_name: &str) -> Result<bool, Thrown>;
    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown>;
    fn get_namespaces(&self) -> Result<Vec<(String, String)>, Thrown>;
    fn get_node(&self, path: &str) -> Result<RawNode, Thrown>;
    fn fetch_user_node_types(&self) -> Result<IndexMap<String, NodeTypeData>, Thrown>;
    fn store_nodes(&self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown>;
}

/// The methods of the client, for an object that possibly extends it.
#[derive(Clone, Copy)]
pub struct Parent<'a> {
    client: &'a Client,
    this: &'a dyn Overrides,
}

impl Client {
    /// Makes the transport.
    #[must_use]
    pub fn new(factory: Arc<dyn FactoryInterface>, connection: Arc<Connection>) -> Self {
        Self {
            base: BaseTransport::default(),
            value_converter: factory.value_converter(),
            factory,
            state: Mutex::new(State {
                connection: Some(connection),
                is_connection_initialized: false,
                uuid_generator: UuidGenerator::default(),
                is_logged_in: false,
                check_login_on_server: true,
                credentials: None,
                workspace_name: None,
                node_identifiers: IndexMap::new(),
                node_type_managers: Vec::new(),
                is_in_transaction: false,
                namespaces: None,
                original_namespaces: None,
                references_to_update: References::new(),
                references_to_delete: DeletedNodes::new(),
                node_processor: None,
                case_sensitive_encoding: None,
            }),
        }
    }

    /// The methods of this class for `this`.
    pub(crate) const fn parent<'a>(&'a self, this: &'a dyn Overrides) -> Parent<'a> {
        Parent { client: self, this }
    }

    const fn own(&self) -> Parent<'_> {
        self.parent(self)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().ignore_poison()
    }

    /// `$this->workspaceName`.
    pub(crate) fn workspace_name(&self) -> Result<String, Thrown> {
        self.state().workspace_name.clone().ok_or_else(|| {
            Thrown::new(
                "Error",
                "Typed property Jackalope\\Transport\\DoctrineDBAL\\Client::$workspaceName \
                 must not be accessed before initialization",
                0,
            )
        })
    }

    /// `$this->inTransaction`.
    pub(crate) fn is_in_transaction(&self) -> bool {
        self.state().is_in_transaction
    }

    /// `$this->namespaces`.
    pub(crate) fn known_namespaces(&self) -> Option<IndexMap<String, String>> {
        self.state().namespaces.clone()
    }

    /// `setNamespaces($namespaces)`.
    pub(crate) fn set_namespaces(&self, namespaces: IndexMap<String, String>) {
        self.state().namespaces = Some(namespaces);
    }

    pub(crate) const fn base(&self) -> &BaseTransport {
        &self.base
    }

    fn database(&self) -> Result<Database, Thrown> {
        self.init_connection().map(Database::new)
    }

    /// Prepares a new connection, and also one that was closed.
    fn init_connection(&self) -> Result<Arc<Connection>, Thrown> {
        let (connection, is_initialized) = {
            let state = self.state();
            (state.connection.clone(), state.is_connection_initialized)
        };
        let Some(connection) = connection else {
            let method = if is_initialized {
                "isConnected"
            } else {
                "getDatabasePlatform"
            };
            return Err(Thrown::new(
                "Error",
                format!("Call to a member function {method}() on null"),
                0,
            ));
        };
        if is_initialized && connection.is_connected() {
            return Ok(connection);
        }
        // For PostgreSQL, upstream also keeps the names of the sequences.
        // Doctrine DBAL 4 does not take them.
        let platform = wait(connection.get_database_platform())?;
        if Platform::of(platform.class()) == Platform::Sqlite {
            let native = wait(connection.get_native_connection())?;
            #[cfg(feature = "pdo_sqlite")]
            sqlite_functions::register(&*native)?;
            #[cfg(not(feature = "pdo_sqlite"))]
            drop(native);
        }
        self.state().is_connection_initialized = true;
        Ok(connection)
    }

    fn generate_uuid(&self) -> String {
        let generator = self.state().uuid_generator.clone();
        (generator.0)()
    }

    /// The collation for paths in MySQL.
    fn mysql_case_sensitive_encoding(&self) -> Result<String, Thrown> {
        let mut state = self.state();
        if let Some(encoding) = &state.case_sensitive_encoding {
            return Ok(encoding.clone());
        }
        let encoding = state
            .connection
            .as_ref()
            .and_then(|connection| encoding(connection.get_params()))
            .ok_or_else(|| {
                Thrown::new(
                    "InvalidArgumentException",
                    "For MySQL, the Doctrine dbal connection must have either \"collate\" or \
                     \"charset\" configured. Alternatively, you can set the encoding with \
                     Jackalope\\Transport\\DoctrineDBAL\\Client::setCaseSensitiveEncoding().",
                    0,
                )
            })?;
        state.case_sensitive_encoding = Some(encoding.clone());
        drop(state);
        Ok(encoding)
    }

    fn node_type_manager(&self) -> Result<Arc<NodeTypeManager>, Thrown> {
        let state = self.state();
        if state.node_type_managers.is_empty() {
            return Err(Thrown::new(
                "Error",
                "Typed property Jackalope\\Transport\\DoctrineDBAL\\Client::$nodeTypeManager \
                 must not be accessed before initialization",
                0,
            ));
        }
        let manager = state
            .node_type_managers
            .iter()
            .rev()
            .find_map(Weak::upgrade);
        drop(state);
        manager.ok_or_else(|| {
            Thrown::new(
                "LogicException",
                "The session of this transport does not exist any more.",
                0,
            )
        })
    }
}

/// The collation from the parameters of the connection.
fn encoding(params: &PhpArray) -> Option<String> {
    if let Some(Value::Array(options)) = params.get(&Key::from("defaultTableOptions"))
        && let Some(collate) = options.get(&Key::from("collate"))
        && !collate.is_null()
    {
        return Some(text(collate));
    }
    let charset = params.get(&Key::from("charset"))?;
    if !charset.is_truthy() {
        return None;
    }
    let charset = text(charset);
    Some(if charset == "binary" {
        charset
    } else {
        format!("{charset}_bin")
    })
}

impl Parent<'_> {
    fn database(self) -> Result<Database, Thrown> {
        self.client.database()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.client.state()
    }

    fn workspace_name(self) -> Result<String, Thrown> {
        self.client.workspace_name()
    }

    /// The prefixes of all namespaces.
    fn namespace_prefixes(self) -> Result<Vec<String>, Thrown> {
        let namespaces = self.this.get_namespaces()?;
        Ok(namespaces.into_iter().map(|(prefix, _)| prefix).collect())
    }
}

fn not_implemented<T>(message: &str) -> Result<T, Thrown> {
    Err(NotImplementedException::thrown(message))
}

impl DbalClient for Client {
    fn get_connection(&self) -> Result<Arc<Connection>, Thrown> {
        self.init_connection()
    }

    fn set_uuid_generator(&self, generator: UuidGenerator) {
        self.state().uuid_generator = generator;
    }

    fn set_check_login_on_server(&self, check: bool) {
        self.state().check_login_on_server = check;
    }

    fn set_case_sensitive_encoding(&self, encoding: &str) {
        self.state().case_sensitive_encoding = Some(encoding.to_owned());
    }
}

impl Overrides for Client {
    fn workspace_exists(&self, workspace_name: &str) -> Result<bool, Thrown> {
        self.own().workspace_exists(workspace_name)
    }

    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        self.own().create_workspace(name, src_workspace)
    }

    fn get_namespaces(&self) -> Result<Vec<(String, String)>, Thrown> {
        self.own().get_namespaces()
    }

    fn get_node(&self, path: &str) -> Result<RawNode, Thrown> {
        self.own().get_node(path)
    }

    fn fetch_user_node_types(&self) -> Result<IndexMap<String, NodeTypeData>, Thrown> {
        self.own().fetch_user_node_types()
    }

    fn store_nodes(&self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown> {
        self.own().store_nodes(operations)
    }
}

/// The interfaces that the client and the client with caches have.
macro_rules! optional_interfaces {
    ($class:ty, $name:literal) => {
        impl php2rs_jackalope_jackalope::transport::OptionalInterfaces for $class {
            fn as_writing(
                &self,
            ) -> Option<&dyn php2rs_jackalope_jackalope::transport::WritingInterface> {
                Some(self)
            }

            fn as_query(
                &self,
            ) -> Option<&dyn php2rs_jackalope_jackalope::transport::QueryInterface> {
                Some(self)
            }

            fn as_transaction(
                &self,
            ) -> Option<&dyn php2rs_jackalope_jackalope::transport::TransactionInterface> {
                Some(self)
            }

            fn as_node_type_management(
                &self,
            ) -> Option<&dyn php2rs_jackalope_jackalope::transport::NodeTypeManagementInterface>
            {
                Some(self)
            }

            fn as_workspace_management(
                &self,
            ) -> Option<&dyn php2rs_jackalope_jackalope::transport::WorkspaceManagementInterface>
            {
                Some(self)
            }

            fn class(&self) -> &str {
                $name
            }
        }
    };
}
pub(crate) use optional_interfaces;

optional_interfaces!(Client, "Jackalope\\Transport\\DoctrineDBAL\\Client");

impl TransportInterface for Client {
    fn get_repository_descriptors(&self) -> Result<PhpArray, Thrown> {
        Ok(workspaces::repository_descriptors())
    }

    fn get_accessible_workspace_names(&self) -> Result<Vec<String>, Thrown> {
        self.own().get_accessible_workspace_names()
    }

    fn login(
        &self,
        credentials: Option<&Arc<dyn CredentialsInterface>>,
        workspace_name: Option<&str>,
    ) -> Result<String, Thrown> {
        self.own().login(credentials, workspace_name)
    }

    fn logout(&self) -> Result<(), Thrown> {
        self.own().logout();
        Ok(())
    }

    fn get_namespaces(&self) -> Result<Vec<(String, String)>, Thrown> {
        self.own().get_namespaces()
    }

    fn get_node(&self, path: &str) -> Result<RawNode, Thrown> {
        self.own().get_node(path)
    }

    fn get_nodes(&self, paths: &[String]) -> Result<Vec<(String, RawNode)>, Thrown> {
        self.own().get_nodes(paths)
    }

    fn get_nodes_by_identifier(
        &self,
        identifiers: &[String],
    ) -> Result<Vec<(String, RawNode)>, Thrown> {
        self.own().get_nodes_by_identifier(identifiers)
    }

    fn get_property(&self, _path: &str) -> Result<RawNode, Thrown> {
        not_implemented("Getting properties by path is not implemented yet")
    }

    fn get_node_by_identifier(&self, uuid: &str) -> Result<RawNode, Thrown> {
        self.own().get_node_by_identifier(uuid)
    }

    fn get_node_path_for_identifier(
        &self,
        uuid: &str,
        workspace: Option<&str>,
    ) -> Result<String, Thrown> {
        self.own().get_node_path_for_identifier(uuid, workspace)
    }

    fn get_binary_stream(&self, path: &str) -> Result<OneOrMany<Resource>, Thrown> {
        self.own().get_binary_stream(path)
    }

    fn get_references(&self, path: &str, name: Option<&str>) -> Result<Vec<String>, Thrown> {
        self.own().get_references(path, name)
    }

    fn get_weak_references(&self, path: &str, name: Option<&str>) -> Result<Vec<String>, Thrown> {
        self.own().get_weak_references(path, name)
    }

    fn set_node_type_manager(&self, node_type_manager: Weak<NodeTypeManager>) {
        let mut state = self.state();
        let managers = &mut state.node_type_managers;
        managers.retain(|manager| manager.strong_count() > 0);
        managers.push(node_type_manager);
        drop(state);
    }

    fn get_node_types(&self, node_types: &[String]) -> Result<Vec<NodeTypeData>, Thrown> {
        self.own().get_node_types(node_types)
    }

    fn set_fetch_depth(&self, depth: i64) {
        self.base.set_fetch_depth(depth);
    }

    fn get_fetch_depth(&self) -> i64 {
        self.base.get_fetch_depth()
    }

    fn set_auto_last_modified(&self, auto_last_modified: bool) {
        self.base.set_auto_last_modified(auto_last_modified);
    }

    fn get_auto_last_modified(&self) -> bool {
        self.base.get_auto_last_modified()
    }
}

impl WritingInterface for Client {
    fn assert_valid_name(&self, name: &str) -> Result<bool, Thrown> {
        self.base.assert_valid_name(name)
    }

    fn copy_node(
        &self,
        src_abs_path: &str,
        dest_abs_path: &str,
        src_workspace: Option<&str>,
    ) -> Result<(), Thrown> {
        self.own()
            .copy_node(src_abs_path, dest_abs_path, src_workspace)
    }

    fn clone_from(
        &self,
        _src_workspace: &str,
        _src_abs_path: &str,
        _dest_abs_path: &str,
        _remove_existing: bool,
    ) -> Result<(), Thrown> {
        not_implemented("Cloning nodes is not implemented yet")
    }

    fn update_node(&self, _node: &Arc<Node>, _src_workspace: &str) -> Result<(), Thrown> {
        not_implemented("Updating nodes is not implemented yet")
    }

    fn move_nodes(&self, operations: &[Arc<MoveNodeOperation>]) -> Result<(), Thrown> {
        self.own().move_nodes(operations)
    }

    fn move_node_immediately(&self, src_abs_path: &str, dst_abs_path: &str) -> Result<(), Thrown> {
        self.own().move_node_immediately(src_abs_path, dst_abs_path)
    }

    fn reorder_children(&self, node: &Arc<Node>) -> Result<(), Thrown> {
        self.own().reorder_children(node)
    }

    fn delete_nodes(&self, operations: &[Arc<RemoveNodeOperation>]) -> Result<(), Thrown> {
        self.own().delete_nodes(operations)
    }

    fn delete_properties(&self, operations: &[Arc<RemovePropertyOperation>]) -> Result<(), Thrown> {
        self.own().delete_properties(operations)
    }

    fn delete_node_immediately(&self, path: &str) -> Result<(), Thrown> {
        self.own().delete_node_immediately(path)
    }

    fn delete_property_immediately(&self, path: &str) -> Result<(), Thrown> {
        self.own().delete_property_immediately(path)
    }

    fn store_nodes(&self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown> {
        self.own().store_nodes(operations)
    }

    fn update_properties(&self, node: &Arc<Node>) -> Result<(), Thrown> {
        self.own().update_properties(node)
    }

    fn register_namespace(&self, prefix: &str, uri: &str) -> Result<(), Thrown> {
        self.own().register_namespace(prefix, uri)
    }

    fn unregister_namespace(&self, prefix: &str) -> Result<(), Thrown> {
        self.own().unregister_namespace(prefix)
    }

    fn prepare_save(&self) -> Result<(), Thrown> {
        self.own().prepare_save()
    }

    fn finish_save(&self) -> Result<(), Thrown> {
        self.own().finish_save()
    }

    fn rollback_save(&self) -> Result<(), Thrown> {
        self.own().rollback_save()
    }
}

impl QueryInterface for Client {
    fn query(&self, query: &dyn Query) -> Result<Vec<RawRow>, Thrown> {
        self.own().query(query)
    }

    fn get_supported_query_languages(&self) -> Result<Vec<String>, Thrown> {
        Ok(query::supported_query_languages())
    }
}

impl NodeTypeManagementInterface for Client {
    fn register_node_types(
        &self,
        types: &[Arc<dyn NodeTypeDefinitionInterface>],
        allow_update: bool,
    ) -> Result<(), Thrown> {
        self.own().register_node_types(types, allow_update)
    }
}

impl WorkspaceManagementInterface for Client {
    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        self.own().create_workspace(name, src_workspace)
    }

    fn delete_workspace(&self, name: &str) -> Result<(), Thrown> {
        self.own().delete_workspace(name)
    }
}

impl TransactionInterface for Client {
    fn begin_transaction(&self) -> Result<Option<String>, Thrown> {
        self.own().begin_transaction()
    }

    fn commit_transaction(&self) -> Result<(), Thrown> {
        self.own().commit_transaction()
    }

    fn rollback_transaction(&self) -> Result<(), Thrown> {
        self.own().rollback_transaction()
    }

    fn set_transaction_timeout(&self, seconds: i64) -> Result<(), Thrown> {
        self.own().set_transaction_timeout(seconds)
    }
}
