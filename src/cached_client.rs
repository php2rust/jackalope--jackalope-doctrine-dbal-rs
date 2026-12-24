//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/CachedClient.php

use std::fmt;
use std::sync::{Arc, Mutex, Weak};

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::serialize::serialize;
use php2rs_compatibility_tools::value::stream::Resource;
use php2rs_compatibility_tools::value::url::urlencode;
use php2rs_compatibility_tools::value::{PhpArray, PhpString, Thrown, Value};
use php2rs_doctrine_dbal::Connection;
use php2rs_jackalope_jackalope::node_type::{NodeTypeData, NodeTypeManager};
use php2rs_jackalope_jackalope::query::{Query, RawRow};
use php2rs_jackalope_jackalope::transport::{
    AddNodeOperation, MoveNodeOperation, NodeTypeManagementInterface, QueryInterface,
    RemoveNodeOperation, RemovePropertyOperation, TransactionInterface, TransportInterface,
    WorkspaceManagementInterface, WritingInterface,
};
use php2rs_jackalope_jackalope::{FactoryInterface, Node, RawNode};
use php2rs_phpcr_phpcr::node_type::NodeTypeDefinitionInterface;
use php2rs_phpcr_phpcr::poison::IgnorePoison;
use php2rs_phpcr_phpcr::{
    CredentialsInterface, ExceptionClass, ItemInterface as _, ItemNotFoundException,
    NodeInterface as _, OneOrMany,
};
use psr_simple_cache::{CacheInterface, Throwable};

use crate::cache_values::{Cached, Rows};
use crate::client::{Overrides, Parent, optional_interfaces};
use crate::support::{list, text};
use crate::{Client, DbalClient, UuidGenerator};

/// The value in the cache for a node that does not exist.
const NOT_FOUND: &str = "ItemNotFoundException";

/// Changes the key of a cache entry to one that the cache permits.
#[derive(Clone)]
pub struct KeySanitizer(Arc<dyn Fn(&str) -> String + Send + Sync>);

impl KeySanitizer {
    /// The function that calls `sanitize`.
    pub fn new(sanitize: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        Self(Arc::new(sanitize))
    }

    /// The key for the cache.
    #[must_use]
    pub fn sanitize(&self, key: &str) -> String {
        (self.0)(key)
    }
}

/// Makes keys that PSR-16 permits.
impl Default for KeySanitizer {
    fn default() -> Self {
        Self::new(|key| {
            let key = urlencode(key.as_bytes());
            text(&Value::from(PhpString::from(key)))
                .replace('%', "_")
                .replace('.', "|")
        })
    }
}

impl fmt::Debug for KeySanitizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Closure")
    }
}

/// The caches by type: `meta`, `nodes` and `query`.
pub type Caches = IndexMap<String, Arc<dyn CacheInterface>>;

/// A [`Client`] that keeps what it reads in caches of PSR-16.
pub struct CachedClient {
    client: Client,
    caches: Caches,
    meta: Arc<dyn CacheInterface>,
    key_sanitizer: Mutex<KeySanitizer>,
}

impl fmt::Debug for CachedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedClient")
            .field("client", &self.client)
            .field("caches", &self.caches.keys())
            .finish_non_exhaustive()
    }
}

/// The error of a cache as the exception of PHP.
fn thrown(error: &Throwable) -> Thrown {
    Thrown::new("Exception", error.to_string(), 0)
}

fn read<T: Cached>(cache: &dyn CacheInterface, key: &str) -> Result<Option<T>, Thrown> {
    let value = cache.get(key.as_bytes(), Value::Null);
    Ok(T::from_value(&value.map_err(|error| thrown(&error))?))
}

fn write(cache: &dyn CacheInterface, key: &str, value: Value) -> Result<(), Thrown> {
    cache
        .set(key.as_bytes(), value, None)
        .map(drop)
        .map_err(|error| thrown(&error))
}

fn delete(cache: &dyn CacheInterface, key: &str) -> Result<(), Thrown> {
    cache
        .delete(key.as_bytes())
        .map(drop)
        .map_err(|error| thrown(&error))
}

/// What the cache knows about a node.
enum Lookup<T> {
    Found(T),
    /// The node does not exist.
    Missing,
    Unknown,
}

fn look_up<T: Cached>(cache: &dyn CacheInterface, key: &str) -> Result<Lookup<T>, Thrown> {
    let value = cache.get(key.as_bytes(), Value::Null);
    let value = value.map_err(|error| thrown(&error))?;
    if matches!(&value, Value::String(text) if text.as_bytes() == NOT_FOUND.as_bytes()) {
        return Ok(Lookup::Missing);
    }
    Ok(T::from_value(&value).map_or(Lookup::Unknown, Lookup::Found))
}

fn is_not_found(error: &Thrown) -> bool {
    ItemNotFoundException::is_class_of(error)
}

/// `$node`, or `None` after `catch (ItemNotFoundException $e)`.
fn found<T>(result: Result<T, Thrown>) -> Result<Option<T>, Thrown> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

impl CachedClient {
    /// Makes the transport.
    ///
    /// # Errors
    ///
    /// `InvalidArgumentException` when the cache `meta` is not there.
    pub fn new(
        factory: Arc<dyn FactoryInterface>,
        connection: Arc<Connection>,
        caches: Caches,
    ) -> Result<Self, Thrown> {
        let Some(meta) = caches.get("meta").cloned() else {
            return Err(Thrown::new(
                "InvalidArgumentException",
                "The meta cache is required when setting up the CachedClient",
                0,
            ));
        };
        Ok(Self {
            client: Client::new(factory, connection),
            caches,
            meta,
            key_sanitizer: Mutex::default(),
        })
    }

    /// Replaces the function that makes the keys.
    pub fn set_key_sanitizer(&self, sanitizer: KeySanitizer) {
        *self.key_sanitizer.lock().ignore_poison() = sanitizer;
    }

    /// The methods of [`Client`] for this object.
    fn parent(&self) -> Parent<'_> {
        self.client.parent(self)
    }

    fn key(&self, key: &str) -> String {
        let sanitizer = self.key_sanitizer.lock().ignore_poison().clone();
        sanitizer.sanitize(key)
    }

    /// The key with the name of the workspace at its end.
    fn workspace_key(&self, key: &str) -> Result<String, Thrown> {
        let workspace_name = self.client.workspace_name()?;
        Ok(self.key(&format!("{key}, {workspace_name}")))
    }

    fn cache(&self, name: &str) -> Option<&dyn CacheInterface> {
        self.caches.get(name).map(|cache| &**cache)
    }

    /// Clears the caches with data of the nodes.
    fn clear_caches(&self) {
        for name in ["nodes", "query"] {
            if let Some(cache) = self.cache(name) {
                cache.clear();
            }
        }
    }

    fn clear_all_caches(&self) {
        for cache in self.caches.values() {
            cache.clear();
        }
    }

    fn clear_node_cache(&self, node: &Node) -> Result<(), Thrown> {
        let key = self.workspace_key(&format!("nodes: {}", node.get_path()?))?;
        let Some(cache) = self.cache("nodes") else {
            return Err(Thrown::new(
                "Error",
                "Call to a member function delete() on null",
                0,
            ));
        };
        delete(cache, &key)?;
        if node.is_node_type("mix:referenceable")? {
            let uuid = node.get_identifier()?;
            delete(
                cache,
                &self.workspace_key(&format!("nodes by uuid: {uuid}"))?,
            )?;
        }
        Ok(())
    }

    /// Clears the caches after a change of nodes that had no error.
    fn cleared(&self, result: Result<(), Thrown>) -> Result<(), Thrown> {
        result?;
        self.clear_caches();
        Ok(())
    }

    /// Saves the namespaces in the cache.
    fn cache_namespaces(&self) -> Result<(), Thrown> {
        let namespaces = self.client.known_namespaces().map_or(Value::Null, |known| {
            known.into_iter().collect::<Vec<_>>().to_value()
        });
        write(&*self.meta, "namespaces", namespaces)
    }

    fn cached_references(
        &self,
        kind: &str,
        path: &str,
        name: Option<&str>,
        read_references: impl FnOnce() -> Result<Vec<String>, Thrown>,
        is_usable: impl FnOnce(&Vec<String>) -> bool,
    ) -> Result<Vec<String>, Thrown> {
        let Some(cache) = self.cache("nodes") else {
            return read_references();
        };
        let name = name.unwrap_or_default();
        let key = self.workspace_key(&format!("nodes {kind}: {path}, {name}"))?;
        if let Some(references) = read::<Vec<_>>(cache, &key)?
            && is_usable(&references)
        {
            return Ok(references);
        }
        let references = read_references()?;
        write(cache, &key, references.to_value())?;
        Ok(references)
    }
}

impl Overrides for CachedClient {
    fn workspace_exists(&self, workspace_name: &str) -> Result<bool, Thrown> {
        let key = self.key(&format!("workspace: {workspace_name}"));
        let known = self.meta.get(key.as_bytes(), Value::Null);
        if !known.map_err(|error| thrown(&error))?.is_null() {
            return Ok(true);
        }
        if !self.parent().workspace_exists(workspace_name)? {
            return Ok(false);
        }
        write(&*self.meta, &key, Value::Bool(true))?;
        Ok(true)
    }

    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        self.parent().create_workspace(name, src_workspace)?;
        delete(&*self.meta, "workspaces")?;
        let key = self.key(&format!("workspace: {name}"));
        write(&*self.meta, &key, Value::Int(1))
    }

    fn get_namespaces(&self) -> Result<Vec<(String, String)>, Thrown> {
        if self.client.known_namespaces().is_some() {
            return self.parent().get_namespaces();
        }
        let key = self.key("namespaces");
        if let Some(namespaces) = read::<Vec<(String, String)>>(&*self.meta, &key)?
            && !namespaces.is_empty()
        {
            self.client
                .set_namespaces(namespaces.iter().cloned().collect());
            return Ok(namespaces);
        }
        let namespaces = self.parent().get_namespaces()?;
        write(&*self.meta, &key, namespaces.to_value())?;
        Ok(namespaces)
    }

    fn get_node(&self, path: &str) -> Result<RawNode, Thrown> {
        let Some(cache) = self.cache("nodes") else {
            return self.parent().get_node(path);
        };
        self.parent().assert_logged_in()?;
        let key = self.workspace_key(&format!("nodes: {path}"))?;
        match look_up(cache, &key)? {
            Lookup::Found(node) => return Ok(node),
            Lookup::Missing => {
                return Err(ItemNotFoundException::thrown(format!(
                    "Item '{path}' not found in workspace '{}'",
                    self.client.workspace_name()?
                )));
            }
            Lookup::Unknown => {}
        }
        let node = self.parent().get_node(path);
        match &node {
            Ok(node) => write(cache, &key, node.to_value())?,
            Err(error) if is_not_found(error) => write(cache, &key, Value::from(NOT_FOUND))?,
            Err(_) => {}
        }
        node
    }

    fn fetch_user_node_types(&self) -> Result<IndexMap<String, NodeTypeData>, Thrown> {
        let key = self.key("node_types");
        let use_cache = !self.client.is_in_transaction();
        if use_cache
            && let Some(types) = read::<Vec<(String, _)>>(&*self.meta, &key)?
            && !types.is_empty()
        {
            return Ok(types.into_iter().collect());
        }
        let types = self.parent().fetch_user_node_types()?;
        if use_cache {
            let types: Vec<_> = types.clone().into_iter().collect();
            write(&*self.meta, &key, types.to_value())?;
        }
        Ok(types)
    }

    fn store_nodes(&self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown> {
        self.cleared(self.parent().store_nodes(operations))
    }
}

impl DbalClient for CachedClient {
    fn get_connection(&self) -> Result<Arc<Connection>, Thrown> {
        self.client.get_connection()
    }

    fn set_uuid_generator(&self, generator: UuidGenerator) {
        self.client.set_uuid_generator(generator);
    }

    fn set_check_login_on_server(&self, check: bool) {
        self.client.set_check_login_on_server(check);
    }

    fn set_case_sensitive_encoding(&self, encoding: &str) {
        self.client.set_case_sensitive_encoding(encoding);
    }
}

optional_interfaces!(
    CachedClient,
    "Jackalope\\Transport\\DoctrineDBAL\\CachedClient"
);

impl TransportInterface for CachedClient {
    fn get_repository_descriptors(&self) -> Result<PhpArray, Thrown> {
        self.client.get_repository_descriptors()
    }

    fn get_accessible_workspace_names(&self) -> Result<Vec<String>, Thrown> {
        let key = self.key("workspaces");
        if let Some(names) = read::<Vec<String>>(&*self.meta, &key)?
            && !names.is_empty()
        {
            return Ok(names);
        }
        let names = self.parent().get_accessible_workspace_names()?;
        write(&*self.meta, &key, names.to_value())?;
        Ok(names)
    }

    fn login(
        &self,
        credentials: Option<&Arc<dyn CredentialsInterface>>,
        workspace_name: Option<&str>,
    ) -> Result<String, Thrown> {
        self.parent().login(credentials, workspace_name)
    }

    fn logout(&self) -> Result<(), Thrown> {
        self.client.logout()
    }

    fn get_namespaces(&self) -> Result<Vec<(String, String)>, Thrown> {
        Overrides::get_namespaces(self)
    }

    fn get_node(&self, path: &str) -> Result<RawNode, Thrown> {
        Overrides::get_node(self, path)
    }

    fn get_nodes(&self, paths: &[String]) -> Result<Vec<(String, RawNode)>, Thrown> {
        if self.cache("nodes").is_none() {
            return self.parent().get_nodes(paths);
        }
        let mut nodes = Vec::new();
        for path in paths {
            if let Some(node) = found(Overrides::get_node(self, path))? {
                nodes.push((path.clone(), node));
            }
        }
        Ok(nodes)
    }

    fn get_nodes_by_identifier(
        &self,
        identifiers: &[String],
    ) -> Result<Vec<(String, RawNode)>, Thrown> {
        let mut nodes = IndexMap::new();
        for uuid in identifiers {
            let node = self
                .get_node_path_for_identifier(uuid, None)
                .and_then(|path| Overrides::get_node(self, &path).map(|node| (path, node)));
            if let Some((path, node)) = found(node)? {
                nodes.insert(path, node);
            }
        }
        Ok(nodes.into_iter().collect())
    }

    fn get_property(&self, path: &str) -> Result<RawNode, Thrown> {
        self.client.get_property(path)
    }

    fn get_node_by_identifier(&self, uuid: &str) -> Result<RawNode, Thrown> {
        let path = self.get_node_path_for_identifier(uuid, None)?;
        let mut node = Overrides::get_node(self, &path)?;
        node.set(":jcr:path", path);
        Ok(node)
    }

    /// The path of the node. As upstream, this ignores `workspace`.
    fn get_node_path_for_identifier(
        &self,
        uuid: &str,
        workspace: Option<&str>,
    ) -> Result<String, Thrown> {
        let parent = self.parent();
        let Some(cache) = self.cache("nodes").filter(|_| workspace.is_none()) else {
            return parent.get_node_path_for_identifier(uuid, None);
        };
        parent.assert_logged_in()?;
        let key = self.workspace_key(&format!("nodes by uuid: {uuid}"))?;
        match look_up(cache, &key)? {
            Lookup::Found(path) => return Ok(path),
            Lookup::Missing => {
                return Err(ItemNotFoundException::thrown(format!(
                    "no item found with uuid {uuid}"
                )));
            }
            Lookup::Unknown => {}
        }
        let path = parent.get_node_path_for_identifier(uuid, None);
        match &path {
            Ok(path) => write(cache, &key, path.to_value())?,
            Err(error) if is_not_found(error) => write(cache, &key, Value::from(NOT_FOUND))?,
            Err(_) => {}
        }
        path
    }

    fn get_binary_stream(&self, path: &str) -> Result<OneOrMany<Resource>, Thrown> {
        self.parent().get_binary_stream(path)
    }

    fn get_references(&self, path: &str, name: Option<&str>) -> Result<Vec<String>, Thrown> {
        let read = || self.parent().get_references(path, name);
        self.cached_references("references", path, name, read, |_| true)
    }

    fn get_weak_references(&self, path: &str, name: Option<&str>) -> Result<Vec<String>, Thrown> {
        let read = || self.parent().get_weak_references(path, name);
        // Upstream reads an empty list again.
        self.cached_references("weak references", path, name, read, |found| {
            !found.is_empty()
        })
    }

    fn set_node_type_manager(&self, node_type_manager: Weak<NodeTypeManager>) {
        self.client.set_node_type_manager(node_type_manager);
    }

    fn get_node_types(&self, node_types: &[String]) -> Result<Vec<NodeTypeData>, Thrown> {
        let names = serialize(&list(node_types.iter().map(String::as_str)));
        let key = self.key(&format!("nodetypes: {}", names.to_string_lossy()));
        if let Some(types) = read::<Vec<_>>(&*self.meta, &key)?
            && !types.is_empty()
        {
            return Ok(types);
        }
        let types = self.parent().get_node_types(node_types)?;
        write(&*self.meta, &key, types.to_value())?;
        Ok(types)
    }

    fn set_fetch_depth(&self, depth: i64) {
        self.client.set_fetch_depth(depth);
    }

    fn get_fetch_depth(&self) -> i64 {
        self.client.get_fetch_depth()
    }

    fn set_auto_last_modified(&self, auto_last_modified: bool) {
        self.client.set_auto_last_modified(auto_last_modified);
    }

    fn get_auto_last_modified(&self) -> bool {
        self.client.get_auto_last_modified()
    }
}

impl WritingInterface for CachedClient {
    fn assert_valid_name(&self, name: &str) -> Result<bool, Thrown> {
        self.client.assert_valid_name(name)
    }

    fn copy_node(
        &self,
        src_abs_path: &str,
        dest_abs_path: &str,
        src_workspace: Option<&str>,
    ) -> Result<(), Thrown> {
        let parent = self.parent();
        self.cleared(parent.copy_node(src_abs_path, dest_abs_path, src_workspace))
    }

    fn clone_from(
        &self,
        src_workspace: &str,
        src_abs_path: &str,
        dest_abs_path: &str,
        remove_existing: bool,
    ) -> Result<(), Thrown> {
        self.client
            .clone_from(src_workspace, src_abs_path, dest_abs_path, remove_existing)
    }

    fn update_node(&self, node: &Arc<Node>, src_workspace: &str) -> Result<(), Thrown> {
        self.client.update_node(node, src_workspace)
    }

    fn move_nodes(&self, operations: &[Arc<MoveNodeOperation>]) -> Result<(), Thrown> {
        self.cleared(self.parent().move_nodes(operations))
    }

    fn move_node_immediately(&self, src_abs_path: &str, dst_abs_path: &str) -> Result<(), Thrown> {
        let parent = self.parent();
        self.cleared(parent.move_node_immediately(src_abs_path, dst_abs_path))
    }

    fn reorder_children(&self, node: &Arc<Node>) -> Result<(), Thrown> {
        self.parent().reorder_children(node)?;
        self.clear_node_cache(node)
    }

    fn delete_nodes(&self, operations: &[Arc<RemoveNodeOperation>]) -> Result<(), Thrown> {
        self.cleared(self.parent().delete_nodes(operations))
    }

    fn delete_properties(&self, operations: &[Arc<RemovePropertyOperation>]) -> Result<(), Thrown> {
        self.cleared(self.parent().delete_properties(operations))
    }

    fn delete_node_immediately(&self, path: &str) -> Result<(), Thrown> {
        self.cleared(self.parent().delete_node_immediately(path))
    }

    fn delete_property_immediately(&self, path: &str) -> Result<(), Thrown> {
        self.cleared(self.parent().delete_property_immediately(path))
    }

    fn store_nodes(&self, operations: &[Arc<AddNodeOperation>]) -> Result<(), Thrown> {
        Overrides::store_nodes(self, operations)
    }

    /// Saves the properties. As upstream, this does not clear a cache.
    fn update_properties(&self, node: &Arc<Node>) -> Result<(), Thrown> {
        self.parent().update_properties(node)
    }

    fn register_namespace(&self, prefix: &str, uri: &str) -> Result<(), Thrown> {
        self.parent().register_namespace(prefix, uri)?;
        self.cache_namespaces()
    }

    fn unregister_namespace(&self, prefix: &str) -> Result<(), Thrown> {
        self.parent().unregister_namespace(prefix)?;
        self.cache_namespaces()
    }

    fn prepare_save(&self) -> Result<(), Thrown> {
        self.parent().prepare_save()
    }

    fn finish_save(&self) -> Result<(), Thrown> {
        self.parent().finish_save()
    }

    fn rollback_save(&self) -> Result<(), Thrown> {
        self.parent().rollback_save()
    }
}

impl QueryInterface for CachedClient {
    fn query(&self, query: &dyn Query) -> Result<Vec<RawRow>, Thrown> {
        let parent = self.parent();
        let Some(cache) = self.cache("query") else {
            return parent.query(query);
        };
        parent.assert_logged_in()?;
        let number = |number: Option<i64>| number.map(|number| number.to_string());
        let key = self.workspace_key(&format!(
            "query: {}, {}, {}, {}",
            query.get_statement()?,
            number(query.get_limit()).unwrap_or_default(),
            number(query.get_offset()).unwrap_or_default(),
            query.get_language()?,
        ))?;
        if let Some(rows) = read::<Rows>(cache, &key)? {
            return Ok(rows);
        }
        let rows = parent.query(query)?;
        write(cache, &key, rows.to_value())?;
        Ok(rows)
    }

    fn get_supported_query_languages(&self) -> Result<Vec<String>, Thrown> {
        self.client.get_supported_query_languages()
    }
}

impl NodeTypeManagementInterface for CachedClient {
    fn register_node_types(
        &self,
        types: &[Arc<dyn NodeTypeDefinitionInterface>],
        allow_update: bool,
    ) -> Result<(), Thrown> {
        self.parent().register_node_types(types, allow_update)?;
        if self.client.is_in_transaction() {
            return Ok(());
        }
        delete(&*self.meta, "node_types")
    }
}

impl WorkspaceManagementInterface for CachedClient {
    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        Overrides::create_workspace(self, name, src_workspace)
    }

    fn delete_workspace(&self, name: &str) -> Result<(), Thrown> {
        self.parent().delete_workspace(name)?;
        delete(&*self.meta, "workspaces")?;
        delete(&*self.meta, &self.key(&format!("workspace: {name}")))?;
        self.clear_caches();
        Ok(())
    }
}

impl TransactionInterface for CachedClient {
    fn begin_transaction(&self) -> Result<Option<String>, Thrown> {
        self.parent().begin_transaction()
    }

    fn commit_transaction(&self) -> Result<(), Thrown> {
        self.parent().commit_transaction()?;
        self.clear_all_caches();
        Ok(())
    }

    fn rollback_transaction(&self) -> Result<(), Thrown> {
        self.parent().rollback_transaction()?;
        self.clear_all_caches();
        Ok(())
    }

    fn set_transaction_timeout(&self, seconds: i64) -> Result<(), Thrown> {
        self.parent().set_transaction_timeout(seconds)
    }
}
