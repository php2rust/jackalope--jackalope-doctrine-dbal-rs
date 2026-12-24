//! A repository for a test, on SQLite in memory.
//!
//! With `JACKALOPE_TEST_URL` (for example
//! `pdo-mysql://root:root@127.0.0.1/jackalope?charset=utf8mb4`) the tests use
//! that database. They then run one after the other, and they remove all data
//! of Jackalope from it.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal tests/FunctionalTestCase.php
//! Upstream: jackalope/jackalope-doctrine-dbal tests/TestCase.php

use std::env;
use std::sync::{Arc, Mutex, MutexGuard};

use php2rs_compatibility_tools::value::{Key, PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::tools::DsnParser;
use php2rs_doctrine_dbal::{Connection, DriverManager, ParameterTypes};
use php2rs_jackalope_jackalope::{Factory, Repository, RepositoryOptions};
use php2rs_jackalope_jackalope_doctrine_dbal::{
    CachedClient, Caches, Client, FullClient, RepositorySchema, RepositorySchemaOptions, block_on,
};
use php2rs_phpcr_phpcr::poison::IgnorePoison;
use php2rs_phpcr_phpcr::{
    CredentialsInterface, NodeInterface, PropertyInterface, RepositoryInterface as _,
    SessionInterface, SimpleCredentials,
};
use psr_simple_cache::CacheInterface;
use symfony_cache::array_adapter::ArrayAdapter;
use symfony_cache::psr16_cache::Psr16Cache;

/// The transport of a test.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Client,
    Cached,
}

pub struct Fixture {
    pub connection: Arc<Connection>,
    pub transport: Arc<dyn FullClient>,
    repository: Arc<Repository>,
    pub session: Arc<dyn SessionInterface>,
    /// Only one test at a time uses the database of a server.
    _guard: Option<MutexGuard<'static, ()>>,
}

/// The parameters of the server for the tests.
fn server() -> Option<PhpArray> {
    let url = env::var("JACKALOPE_TEST_URL").ok()?;
    Some(DsnParser::default().parse(url.as_bytes()).unwrap())
}

/// A connection that has the tables, without content.
pub fn connection() -> (Arc<Connection>, Option<MutexGuard<'static, ()>>) {
    static SERVER: Mutex<()> = Mutex::new(());
    let server = server();
    let guard = server.is_some().then(|| SERVER.lock().ignore_poison());
    let params = server.unwrap_or_else(|| {
        PhpArray::from_iter([
            ("driver", Value::from("pdo_sqlite")),
            ("memory", Value::Bool(true)),
        ])
    });
    let connection = Arc::new(DriverManager::get_connection(params, None).unwrap());
    let options = RepositorySchemaOptions::default();
    let schema = RepositorySchema::new(options, Some(Arc::clone(&connection))).unwrap();
    schema.reset().unwrap();
    (connection, guard)
}

pub fn array_cache() -> Arc<dyn CacheInterface> {
    Arc::new(Psr16Cache::new(Arc::new(ArrayAdapter::new())))
}

fn login(repository: &Arc<Repository>) -> Arc<dyn SessionInterface> {
    let credentials: Arc<dyn CredentialsInterface> =
        Arc::new(SimpleCredentials::new("user", "passwd"));
    repository.login(Some(&credentials), Some("tests")).unwrap()
}

impl Fixture {
    pub fn new(kind: Kind) -> Self {
        let (connection, guard) = connection();
        let factory = Factory::new();
        let transport: Arc<dyn FullClient> = match kind {
            Kind::Client => Arc::new(Client::new(factory, Arc::clone(&connection))),
            Kind::Cached => {
                let caches = Caches::from([
                    ("nodes".to_owned(), array_cache()),
                    ("meta".to_owned(), array_cache()),
                ]);
                Arc::new(CachedClient::new(factory, Arc::clone(&connection), caches).unwrap())
            }
        };
        Self::with_transport(connection, guard, transport)
    }

    pub fn with_transport(
        connection: Arc<Connection>,
        guard: Option<MutexGuard<'static, ()>>,
        transport: Arc<dyn FullClient>,
    ) -> Self {
        transport.create_workspace("default", None).unwrap();
        let options = RepositoryOptions::default();
        let repository = Repository::new(None, Arc::clone(&transport) as _, options);
        transport.create_workspace("tests", None).unwrap();
        let session = login(&repository);
        Self {
            connection,
            transport,
            repository,
            session,
            _guard: guard,
        }
    }

    /// Another session on the same transport.
    pub fn login(&self) -> Arc<dyn SessionInterface> {
        login(&self.repository)
    }

    pub fn root(&self) -> Arc<dyn NodeInterface> {
        self.session.get_root_node().unwrap()
    }

    pub fn node(&self, path: &str) -> Arc<dyn NodeInterface> {
        self.session.get_node(path, -1).unwrap()
    }

    pub fn save(&self) {
        self.session.save().unwrap();
    }

    /// `executeQuery($sql, $params)->fetchAllAssociative()`.
    pub fn rows(&self, sql: &str, params: &[(&str, &str)]) -> Vec<PhpArray> {
        let params: PhpArray = params
            .iter()
            .map(|&(name, value)| (name, Value::from(value)))
            .collect();
        let types = ParameterTypes::new();
        block_on(self.connection.fetch_all_associative(sql, &params, &types)).unwrap()
    }
}

pub fn get<'a>(row: &'a PhpArray, name: &str) -> &'a Value {
    row.get(&Key::from(name)).unwrap()
}

pub fn text(row: &PhpArray, name: &str) -> String {
    get(row, name)
        .to_php_string()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// `(int) $row[$name]`: MySQL gives the number as text.
pub fn int(row: &PhpArray, name: &str) -> i64 {
    text(row, name).parse().unwrap()
}

/// `$node->setProperty($name, $value)`.
pub fn set(
    node: &Arc<dyn NodeInterface>,
    name: &str,
    value: impl Into<Value>,
) -> Arc<dyn PropertyInterface> {
    try_set(node, name, value, None).unwrap()
}

pub fn try_set(
    node: &Arc<dyn NodeInterface>,
    name: &str,
    value: impl Into<Value>,
    r#type: Option<i64>,
) -> Result<Arc<dyn PropertyInterface>, Thrown> {
    node.set_property(name, &value.into(), r#type)
}

/// `$node->addNode($name)`.
pub fn add(node: &Arc<dyn NodeInterface>, name: &str) -> Arc<dyn NodeInterface> {
    node.add_node(name, None).unwrap()
}
