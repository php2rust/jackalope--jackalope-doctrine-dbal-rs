//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/LoggingClient.php

use std::sync::Arc;

use php2rs_compatibility_tools::value::object::StdClass;
use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::Connection;
use php2rs_jackalope_jackalope::query::{Query, RawRow};
use php2rs_jackalope_jackalope::transport::logging::LoggerInterface;
use php2rs_jackalope_jackalope::transport::{
    AbstractReadLoggingWrapper, AbstractReadWriteLoggingWrapper, NodeTypeManagementInterface,
    QueryInterface, TransactionInterface, TransportInterface, WorkspaceManagementInterface,
};
use php2rs_phpcr_phpcr::node_type::NodeTypeDefinitionInterface;

use crate::DbalClient;
use crate::client::optional_interfaces;
use crate::support::array;

/// The methods of all interfaces that the clients have.
pub trait FullClient:
    DbalClient
    + QueryInterface
    + NodeTypeManagementInterface
    + WorkspaceManagementInterface
    + TransactionInterface
{
}

impl<T> FullClient for T where
    T: DbalClient
        + QueryInterface
        + NodeTypeManagementInterface
        + WorkspaceManagementInterface
        + TransactionInterface
{
}

/// Tells a logger about the calls of a [`Client`](crate::Client) or
/// [`CachedClient`](crate::CachedClient).
#[derive(Debug)]
pub struct LoggingClient {
    client: Arc<dyn FullClient>,
    transport: Arc<dyn TransportInterface>,
    logger: Arc<dyn LoggerInterface>,
}

impl LoggingClient {
    /// Makes the transport. PHP also gets the factory, which it does not
    /// use.
    pub fn new(client: Arc<dyn FullClient>, logger: Arc<dyn LoggerInterface>) -> Self {
        Self {
            transport: Arc::clone(&client) as _,
            client,
            logger,
        }
    }

    /// [`DbalClient::get_connection`] of the client.
    ///
    /// # Errors
    ///
    /// The errors of the client.
    pub fn get_connection(&self) -> Result<Arc<Connection>, Thrown> {
        self.client.get_connection()
    }

    /// [`DbalClient::set_check_login_on_server`] of the client.
    pub fn set_check_login_on_server(&self, check: bool) {
        self.client.set_check_login_on_server(check);
    }
}

optional_interfaces!(
    LoggingClient,
    "Jackalope\\Transport\\DoctrineDBAL\\LoggingClient"
);

impl AbstractReadLoggingWrapper for LoggingClient {
    fn transport(&self) -> &Arc<dyn TransportInterface> {
        &self.transport
    }

    fn logger(&self) -> &Arc<dyn LoggerInterface> {
        &self.logger
    }
}

impl AbstractReadWriteLoggingWrapper for LoggingClient {}

impl QueryInterface for LoggingClient {
    /// Runs the query, and logs it. The logger of PHP gets the query object;
    /// here it gets an object with the statement and the language.
    fn query(&self, query: &dyn Query) -> Result<Vec<RawRow>, Thrown> {
        let logged = StdClass::object(array([
            ("statement", Value::from(query.get_statement()?)),
            ("language", Value::from(query.get_language()?)),
        ]));
        self.logger.start_call(
            "query",
            Some(PhpArray::list([logged])),
            Some(array([(
                "fetchDepth",
                Value::Int(self.client.get_fetch_depth()),
            )])),
        );
        let rows = self.client.query(query)?;
        self.logger.stop_call();
        Ok(rows)
    }

    fn get_supported_query_languages(&self) -> Result<Vec<String>, Thrown> {
        self.client.get_supported_query_languages()
    }
}

impl NodeTypeManagementInterface for LoggingClient {
    fn register_node_types(
        &self,
        types: &[Arc<dyn NodeTypeDefinitionInterface>],
        allow_update: bool,
    ) -> Result<(), Thrown> {
        self.client.register_node_types(types, allow_update)
    }
}

impl WorkspaceManagementInterface for LoggingClient {
    fn create_workspace(&self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        self.client.create_workspace(name, src_workspace)
    }

    fn delete_workspace(&self, name: &str) -> Result<(), Thrown> {
        self.client.delete_workspace(name)
    }
}

impl TransactionInterface for LoggingClient {
    fn begin_transaction(&self) -> Result<Option<String>, Thrown> {
        self.client.begin_transaction()
    }

    fn commit_transaction(&self) -> Result<(), Thrown> {
        self.client.commit_transaction()
    }

    fn rollback_transaction(&self) -> Result<(), Thrown> {
        self.client.rollback_transaction()
    }

    fn set_transaction_timeout(&self, seconds: i64) -> Result<(), Thrown> {
        self.client.set_transaction_timeout(seconds)
    }
}
