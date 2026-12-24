//! Upstream: jackalope/jackalope-doctrine-dbal tests/Tools/Console/InitDoctrineDbalCommandTest.php

use std::iter;
use std::sync::Arc;

use php2rs_compatibility_tools::value::{PhpArray, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::console::{DoctrineDbalHelper, application};
use php2rs_doctrine_dbal::driver::BoxFuture;
use php2rs_doctrine_dbal::driver::pdo_sqlite::Driver;
use php2rs_doctrine_dbal::platforms::{AbstractPlatform, MySQLPlatform, SharedPlatform};
use php2rs_doctrine_dbal::{Connection, ConnectionOverrides, Exception, ParameterTypes};
use symfony_console::helper::helper_set::HelperSet;
use symfony_console::tester::command_tester::{CommandTester, ExecuteOptions};

/// The mock of the connection: MySQL, without a server.
struct Mock {
    platform: Arc<MySQLPlatform>,
    has_tables: bool,
}

impl ConnectionOverrides for Mock {
    fn execute_statement<'a>(
        &'a self,
        _connection: &'a Connection,
        _sql: &'a str,
        _params: &'a PhpArray,
        _types: &'a ParameterTypes,
    ) -> Option<BoxFuture<'a, Result<i64, Exception>>> {
        let result = if self.has_tables {
            let state = Some("42S01".to_owned());
            Err(Exception::driver("PDOException", "", state, 0))
        } else {
            Ok(0)
        };
        Some(Box::pin(async { result }))
    }

    fn get_database_platform<'a>(
        &'a self,
        _connection: &'a Connection,
    ) -> Option<BoxFuture<'a, Result<&'a (dyn AbstractPlatform + Send + Sync + 'static), Exception>>>
    {
        let platform: &(dyn AbstractPlatform + Send + Sync + 'static) = &*self.platform;
        Some(Box::pin(async move { Ok(platform) }))
    }

    fn get_shared_database_platform<'a>(
        &'a self,
        _connection: &'a Connection,
    ) -> Option<BoxFuture<'a, Result<SharedPlatform, Exception>>> {
        let platform: SharedPlatform = Arc::clone(&self.platform) as _;
        Some(Box::pin(async move { Ok(platform) }))
    }
}

/// Runs the command and gives its output.
fn execute(has_tables: bool, options: &[&str], status: i64) -> String {
    let mock = Mock {
        platform: Arc::default(),
        has_tables,
    };
    let driver = Arc::new(Driver);
    let connection = Connection::with_overrides(PhpArray::new(), driver, None, Arc::new(mock));
    let helper = DoctrineDbalHelper::new(Arc::new(connection));
    let helpers = HelperSet::new(vec![(Some("phpcr".to_owned()), Arc::new(helper))]);
    let mut application = application(Arc::new(helpers)).unwrap();
    let command = application.find("jackalope:init:dbal").unwrap();
    let mut tester = CommandTester::new(command);
    let input = iter::once(("command", Value::from("jackalope:init:dbal")))
        .chain(options.iter().map(|&name| (name, Value::Bool(true))))
        .collect();
    let result = tester.execute(input, ExecuteOptions::default()).unwrap();
    let display = tester.get_display(true).unwrap();
    assert_eq!(result, status, "{display}");
    display
}

const DONE: &str = "Jackalope Doctrine DBAL tables have been initialized successfully.\n";

#[test]
fn testCommandMissingForce() {
    let display = execute(false, &[], 2);
    assert!(display.starts_with("ATTENTION: "), "{display}");
}

#[test]
fn testCommandDumpSql() {
    let display = execute(false, &["--dump-sql"], 0);
    assert!(
        display.starts_with("CREATE TABLE phpcr_namespaces"),
        "{display}"
    );
}

#[test]
fn testCommandDumpSqlWithDrop() {
    let display = execute(false, &["--dump-sql", "--drop"], 0);
    assert!(display.contains("DROP TABLE phpcr_nodes"), "{display}");
    assert!(display.contains("CREATE TABLE phpcr_nodes"), "{display}");
}

#[test]
fn testCommandForce() {
    assert_eq!(execute(false, &["--force"], 0), DONE);
}

#[test]
fn testCommandForceAndDrop() {
    assert_eq!(execute(false, &["--force", "--drop"], 0), DONE);
}

#[test]
fn testCommandTableExists() {
    let display = execute(true, &["--force", "--drop"], 1);
    let message = "\nThe tables already exist. Nothing was changed.\n\n";
    assert_eq!(display, message);
}
