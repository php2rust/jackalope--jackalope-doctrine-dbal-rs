//! Upstream: jackalope/jackalope-doctrine-dbal tests/RepositoryFactoryDoctrineDBALTest.php

use php2rs_compatibility_tools::value::PhpArray;
use php2rs_jackalope_jackalope_doctrine_dbal::{Parameters, RepositoryFactoryDoctrineDbal};
use php2rs_phpcr_phpcr::{ConfigurationException, ExceptionClass, RepositoryFactoryInterface};

use crate::support::connection;

fn assert_error(parameters: &PhpArray, part: &str) {
    let factory = RepositoryFactoryDoctrineDbal;
    let error = factory.get_repository(Some(parameters)).unwrap_err();
    assert!(ConfigurationException::is_class_of(&error), "{error:?}");
    let message = error.message.to_string_lossy().into_owned();
    assert!(message.contains(part), "{message}");
}

#[test]
fn testMissingRequired() {
    assert_error(&PhpArray::new(), "missing");
}

#[test]
fn testExtraParameter() {
    let (connection, _guard) = connection();
    let parameters = Parameters::new(connection).set("unknown", "garbage");
    assert_error(&parameters.into(), "unknown");
}
