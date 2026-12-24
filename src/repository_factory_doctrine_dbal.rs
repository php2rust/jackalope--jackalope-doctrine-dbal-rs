//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/RepositoryFactoryDoctrineDBAL.php

use std::fmt;
use std::sync::Arc;

use php2rs_compatibility_tools::value::{Key, PhpArray, PhpObject, Thrown, Value};
use php2rs_doctrine_dbal::Connection;
use php2rs_jackalope_jackalope::transport::TransportInterface;
use php2rs_jackalope_jackalope::transport::logging::LoggerInterface;
use php2rs_jackalope_jackalope::{Factory, FactoryInterface, Repository, RepositoryOptions};
use php2rs_phpcr_phpcr::{
    ConfigurationException, ExceptionClass, RepositoryFactoryInterface, RepositoryInterface,
};

use crate::cached_client::Caches;
use crate::database::wait;
use crate::logging_client::FullClient;
use crate::support::text;
use crate::{CachedClient, Client, LoggingClient, UuidGenerator};

/// `Session::OPTION_AUTO_LASTMODIFIED`.
const OPTION_AUTO_LASTMODIFIED: &str = "jackalope.auto_lastmodified";

/// The descriptions of the parameters; the first one is required.
const PARAMETERS: [(&str, &str); 10] = [
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_DOCTRINE_DBAL_CONNECTION,
        "Doctrine\\DBAL\\Connection (required): connection instance",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_FACTORY,
        "string or object: Use a custom factory class for Jackalope objects",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_CHECK_LOGIN_ON_SERVER,
        "boolean: if set to empty or false, skip initial check whether repository exists. Enabled by default, disable to gain a few milliseconds off each repository instantiation.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_UUID_GENERATOR,
        "Closure: A callable that provides universally unique ids to overwrite the default generator.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_CASE_SENSITIVE_ENCODING,
        "string: Define the collation for MySQL. Override if automatic determination fails.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_DISABLE_TRANSACTIONS,
        "boolean: if set and not empty, transactions are disabled, otherwise transactions are enabled. If transactions are enabled but not actively used, every save operation is wrapped into a transaction.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_DISABLE_STREAM_WRAPPER,
        "boolean: if set and not empty, stream wrapper is disabled, otherwise the stream wrapper is enabled and streams are only fetched when reading from for the first time. If your code always uses all binary properties it reads, you can disable this for a small performance gain.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_DATA_CACHES,
        "array: an array of PSR-16 SimpleCache. Keys can be \"meta\" and \"nodes\", should be separate namespaces for best performance.",
    ),
    (
        RepositoryFactoryDoctrineDbal::JACKALOPE_LOGGER,
        "Psr\\Log\\LoggerInterface: Use the LoggingClient to wrap the default transport Client",
    ),
    (
        OPTION_AUTO_LASTMODIFIED,
        "boolean: Whether to automatically update nodes having mix:lastModified. Defaults to true.",
    ),
];

/// An object of Rust as a value of a parameter.
struct Service<T> {
    class: &'static str,
    object: T,
}

impl<T> fmt::Debug for Service<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.class)
    }
}

impl<T: Send + Sync + 'static> PhpObject for Service<T> {
    fn class(&self) -> &str {
        self.class
    }

    fn properties(&self) -> PhpArray {
        PhpArray::new()
    }
}

/// Makes the array of parameters for
/// [`RepositoryFactoryDoctrineDbal`](RepositoryFactoryInterface::get_repository).
///
/// The array has objects of Rust in it, which only the methods here can put
/// there. All other parameters are usual values: use [`Parameters::set`].
#[derive(Debug, Clone, Default)]
pub struct Parameters(PhpArray);

impl Parameters {
    /// The required parameter: the connection.
    #[must_use]
    pub fn new(connection: Arc<Connection>) -> Self {
        Self::default().service(
            RepositoryFactoryDoctrineDbal::JACKALOPE_DOCTRINE_DBAL_CONNECTION,
            "Doctrine\\DBAL\\Connection",
            connection,
        )
    }

    fn service<T: Send + Sync + 'static>(self, name: &str, class: &'static str, object: T) -> Self {
        self.set(name, Value::new_object(Service { class, object }))
    }

    /// Sets a parameter that is no object.
    #[must_use]
    pub fn set(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.0.insert(name, value.into());
        self
    }

    /// The factory for the objects of Jackalope.
    #[must_use]
    pub fn factory(self, factory: Arc<dyn FactoryInterface>) -> Self {
        self.service(
            RepositoryFactoryDoctrineDbal::JACKALOPE_FACTORY,
            "Jackalope\\FactoryInterface",
            factory,
        )
    }

    /// The generator for the identifiers of nodes.
    #[must_use]
    pub fn uuid_generator(self, generator: UuidGenerator) -> Self {
        self.service(
            RepositoryFactoryDoctrineDbal::JACKALOPE_UUID_GENERATOR,
            "Closure",
            generator,
        )
    }

    /// The caches. With a cache `meta`, the repository uses a
    /// [`CachedClient`].
    #[must_use]
    pub fn data_caches(self, caches: Caches) -> Self {
        self.service(
            RepositoryFactoryDoctrineDbal::JACKALOPE_DATA_CACHES,
            "array",
            caches,
        )
    }

    /// The logger. With it, the repository uses a [`LoggingClient`].
    #[must_use]
    pub fn logger(self, logger: Arc<dyn LoggerInterface>) -> Self {
        self.service(
            RepositoryFactoryDoctrineDbal::JACKALOPE_LOGGER,
            "Jackalope\\Transport\\Logging\\LoggerInterface",
            logger,
        )
    }
}

impl From<Parameters> for PhpArray {
    fn from(parameters: Parameters) -> Self {
        parameters.0
    }
}

/// Makes repositories that keep their content in a database.
#[derive(Debug, Clone, Copy, Default)]
pub struct RepositoryFactoryDoctrineDbal;

impl RepositoryFactoryDoctrineDbal {
    /// The parameter for [`Parameters::factory`].
    pub const JACKALOPE_FACTORY: &'static str = "jackalope.factory";
    /// The parameter for [`Parameters::new`].
    pub const JACKALOPE_DOCTRINE_DBAL_CONNECTION: &'static str =
        "jackalope.doctrine_dbal_connection";
    /// The parameter for [`Parameters::data_caches`].
    pub const JACKALOPE_DATA_CACHES: &'static str = "jackalope.data_caches";
    /// Whether the login looks for the workspace in the database.
    pub const JACKALOPE_CHECK_LOGIN_ON_SERVER: &'static str = "jackalope.check_login_on_server";
    /// The parameter for [`Parameters::uuid_generator`].
    pub const JACKALOPE_UUID_GENERATOR: &'static str = "jackalope.uuid_generator";
    /// The collation with which MySQL compares paths.
    pub const JACKALOPE_CASE_SENSITIVE_ENCODING: &'static str = "jackalope.case_sensitive_encoding";
    /// The parameter for [`Parameters::logger`].
    pub const JACKALOPE_LOGGER: &'static str = "jackalope.logger";
    /// Whether the repository uses no transactions.
    pub const JACKALOPE_DISABLE_TRANSACTIONS: &'static str = "jackalope.disable_transactions";
    /// Whether the repository reads binary values immediately.
    pub const JACKALOPE_DISABLE_STREAM_WRAPPER: &'static str = "jackalope.disable_stream_wrapper";
}

/// The object in a parameter; `None` without the parameter.
fn service<T: Clone + Send + Sync + 'static>(
    parameters: &PhpArray,
    name: &str,
) -> Result<Option<T>, Thrown> {
    let Some(value) = parameters.get(&Key::from(name)) else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .and_then(|object| object.downcast_ref::<Service<T>>())
        .map(|service| service.object.clone());
    if object.is_some() {
        return Ok(object);
    }
    Err(Thrown::new(
        "TypeError",
        format!(
            "The parameter {name} is of type {}. Use the methods of Parameters to set it.",
            value.debug_type()
        ),
        0,
    ))
}

/// `!empty($parameters[$name])`.
fn is_set(parameters: &PhpArray, name: &str) -> bool {
    parameters
        .get(&Key::from(name))
        .is_some_and(Value::is_truthy)
}

impl RepositoryFactoryInterface for RepositoryFactoryDoctrineDbal {
    /// Makes the repository. The parameters come from [`Parameters`].
    ///
    /// For Oracle, upstream adds a middleware to the configuration of the
    /// connection for names of columns with small letters. The connection
    /// already has its driver then, and thus the middleware has no effect.
    /// Give the connection this middleware when you make it.
    fn get_repository(
        &self,
        parameters: Option<&PhpArray>,
    ) -> Result<Option<Arc<dyn RepositoryInterface>>, Thrown> {
        let Some(parameters) = parameters else {
            return Err(ConfigurationException::thrown(
                "Jackalope-doctrine-dbal needs parameters",
            ));
        };
        let connection =
            service::<Arc<Connection>>(parameters, Self::JACKALOPE_DOCTRINE_DBAL_CONNECTION);
        if matches!(connection, Ok(None)) {
            return Err(ConfigurationException::thrown(format!(
                "A required parameter is missing: {}",
                Self::JACKALOPE_DOCTRINE_DBAL_CONNECTION
            )));
        }
        let unknown: Vec<_> = parameters
            .iter()
            .map(|(key, _)| text(&key.to_value()))
            .filter(|key| !PARAMETERS.iter().any(|(name, _)| name == key))
            .collect();
        if !unknown.is_empty() {
            return Err(ConfigurationException::thrown(format!(
                "Additional unknown parameters found: {}",
                unknown.join(", ")
            )));
        }
        let Some(connection) = connection? else {
            return Ok(None);
        };
        let factory = service::<Arc<dyn FactoryInterface>>(parameters, Self::JACKALOPE_FACTORY)?
            .unwrap_or_else(|| Factory::new());
        // Upstream asks for the platform, and thus a database that is not
        // there gives its error here.
        wait(connection.get_database_platform())?;

        let caches = service::<Caches>(parameters, Self::JACKALOPE_DATA_CACHES)?
            .filter(|caches| caches.contains_key("meta"));
        let client: Arc<dyn FullClient> = match caches {
            Some(caches) => Arc::new(CachedClient::new(Arc::clone(&factory), connection, caches)?),
            None => Arc::new(Client::new(Arc::clone(&factory), connection)),
        };
        if let Some(check) = parameters.get(&Key::from(Self::JACKALOPE_CHECK_LOGIN_ON_SERVER)) {
            client.set_check_login_on_server(check.is_truthy());
        }
        if let Some(generator) = service(parameters, Self::JACKALOPE_UUID_GENERATOR)? {
            client.set_uuid_generator(generator);
        }
        if let Some(encoding) = parameters.get(&Key::from(Self::JACKALOPE_CASE_SENSITIVE_ENCODING))
        {
            client.set_case_sensitive_encoding(&text(encoding));
        }
        let logger = service::<Arc<dyn LoggerInterface>>(parameters, Self::JACKALOPE_LOGGER)?;
        let transport: Arc<dyn TransportInterface> = match logger {
            Some(logger) => Arc::new(LoggingClient::new(client, logger)),
            None => client,
        };

        let defaults = RepositoryOptions::default();
        let options = RepositoryOptions {
            transactions: !is_set(parameters, Self::JACKALOPE_DISABLE_TRANSACTIONS),
            stream_wrapper: !is_set(parameters, Self::JACKALOPE_DISABLE_STREAM_WRAPPER),
            auto_last_modified: parameters
                .get(&Key::from(OPTION_AUTO_LASTMODIFIED))
                .map_or(defaults.auto_last_modified, Value::is_truthy),
        };
        Ok(Some(Repository::new(Some(factory), transport, options)))
    }

    fn get_configuration_keys(&self) -> Result<Vec<(String, String)>, Thrown> {
        Ok(PARAMETERS
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .to_vec())
    }
}
