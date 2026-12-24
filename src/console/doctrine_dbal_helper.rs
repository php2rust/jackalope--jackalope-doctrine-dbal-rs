//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Tools/Console/Helper/DoctrineDbalHelper.php

use std::sync::Arc;

use php2rust_doctrine_dbal::Connection;
use symfony_console::helper::helper_set::HelperInterface;

/// Gives the commands the connection.
#[derive(Debug, Clone)]
pub struct DoctrineDbalHelper {
    connection: Arc<Connection>,
}

impl DoctrineDbalHelper {
    /// The helper for a connection.
    #[must_use]
    pub const fn new(connection: Arc<Connection>) -> Self {
        Self { connection }
    }

    /// The connection.
    pub fn get_connection(&self) -> Arc<Connection> {
        Arc::clone(&self.connection)
    }
}

impl HelperInterface for DoctrineDbalHelper {
    fn get_name(&self) -> &'static str {
        "jackalope-doctrine-dbal"
    }
}
