//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/Query/QOMWalkerTest.php

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use php2rs_compatibility_tools::value::{Thrown, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::block_on;
use php2rs_jackalope_jackalope_doctrine_dbal::query::{QomWalker, Subtypes};
use php2rs_jackalope_jackalope::Factory;
use php2rs_jackalope_jackalope::query::qom::{Length, PropertyValue, QueryObjectModelFactory};
use php2rs_phpcr_phpcr::ExceptionClass;
use php2rs_phpcr_phpcr::query::InvalidQueryException;
use php2rs_phpcr_phpcr::query::qom::query_object_model_constants_interface::{
    JCR_OPERATOR_EQUAL_TO, JCR_OPERATOR_GREATER_THAN, JCR_OPERATOR_GREATER_THAN_OR_EQUAL_TO,
    JCR_OPERATOR_LESS_THAN, JCR_OPERATOR_LESS_THAN_OR_EQUAL_TO, JCR_OPERATOR_LIKE,
    JCR_OPERATOR_NOT_EQUAL_TO,
};
use php2rs_phpcr_phpcr::query::qom::{
    ConstraintInterface, OrderingInterface, QueryObjectModelFactoryInterface,
};
use rstest::rstest;

use crate::support::connection;

const DEFAULT_COLUMNS: &str =
    "n0.path AS n0_path, n0.identifier AS n0_identifier, n0.props AS n0_props";

/// The mock of the node type manager: each type exists, without subtypes.
#[derive(Debug, Default)]
struct NodeTypes {
    calls: AtomicUsize,
}

impl Subtypes for NodeTypes {
    fn has_node_type(&self, _name: &str) -> Result<bool, Thrown> {
        Ok(true)
    }

    fn get_subtypes(&self, _name: &str) -> Result<Vec<String>, Thrown> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Vec::new())
    }
}

type Qom = dyn QueryObjectModelFactoryInterface;

fn factory() -> Arc<Qom> {
    Arc::new(QueryObjectModelFactory::new(Factory::new(), None))
}

/// The SQL of the query on `nt:unstructured`. Upstream expects one call of
/// `getSubtypes()`.
#[expect(clippy::needless_pass_by_value, reason = "short calls in the tests")]
fn walk(
    qom: &Qom,
    constraint: Option<Arc<dyn ConstraintInterface>>,
    orderings: &[Arc<dyn OrderingInterface>],
) -> Result<String, Thrown> {
    let node_types = NodeTypes::default();
    let selector = qom.selector("nt:unstructured", "nt:unstructured")?;
    let query = qom.create_query(&(selector as _), constraint.as_ref(), orderings, &[])?;
    let (connection, _guard) = connection();
    let mut walker = QomWalker::new(&node_types, connection, Vec::new())?;
    let result = walker.walk_qom_query(&*query, None, None);
    assert_eq!(node_types.calls.load(Ordering::Relaxed), 1);
    Ok(result?.sql)
}

/// The SQL that upstream expects, with this text after the node type.
fn expected(rest: &str) -> String {
    format!(
        "SELECT {DEFAULT_COLUMNS} FROM phpcr_nodes n0 \
         WHERE n0.workspace_name = ? AND n0.type IN ('nt:unstructured'){rest}"
    )
}

fn compare(
    qom: &Qom,
    property: &str,
    operator: &str,
    value: impl Into<Value>,
) -> Arc<dyn ConstraintInterface> {
    let property = qom.property_value("nt:unstructured", property).unwrap();
    let literal = qom.literal(&value.into()).unwrap();
    qom.comparison(&(property as _), operator, &(literal as _))
        .unwrap()
}

/// `jcr:path = '/'`. The operator of upstream is `=`, not the constant.
fn is_root(qom: &Qom) -> Arc<dyn ConstraintInterface> {
    compare(qom, "jcr:path", "=", "/")
}

#[test]
fn testDefaultQuery() {
    assert_eq!(walk(&*factory(), None, &[]).unwrap(), expected(""));
}

#[test]
fn testQueryWithPathComparisonConstraint() {
    let qom = factory();
    let sql = walk(&*qom, Some(is_root(&*qom)), &[]).unwrap();
    assert_eq!(sql, expected(" AND n0.path = '/'"));
}

#[test]
fn testQueryWithPropertyComparisonConstraint() {
    let qom = factory();
    let constraint = compare(&*qom, "jcr:createdBy", "=", "beberlei");
    let sql = walk(&*qom, Some(constraint), &[]).unwrap();
    let part = "//sv:property[@sv:name=\"jcr:createdBy\"]/sv:value";
    assert!(sql.contains(part), "{sql}");
}

#[test]
fn testQueryWithPropertyComparisonConstraintNumericLiteral() {
    let qom = factory();
    let constraint = compare(&*qom, "price", ">", 100);
    let sql = walk(&*qom, Some(constraint), &[]).unwrap();
    assert!(sql.contains("> 100"), "{sql}");
}

#[test]
fn testQueryWithAndConstraint() {
    let qom = factory();
    let constraint = qom.and_constraint(&is_root(&*qom), &is_root(&*qom));
    let sql = walk(&*qom, Some(constraint.unwrap()), &[]).unwrap();
    assert_eq!(sql, expected(" AND (n0.path = '/' AND n0.path = '/')"));
}

#[test]
fn testQueryWithOrConstraint() {
    let qom = factory();
    let constraint = qom.or_constraint(&is_root(&*qom), &is_root(&*qom));
    let sql = walk(&*qom, Some(constraint.unwrap()), &[]).unwrap();
    assert_eq!(sql, expected(" AND (n0.path = '/' OR n0.path = '/')"));
}

#[test]
fn testQueryWithNotConstraint() {
    let qom = factory();
    let constraint = qom.not_constraint(&is_root(&*qom)).unwrap();
    let sql = walk(&*qom, Some(constraint), &[]).unwrap();
    assert_eq!(sql, expected(" AND NOT (n0.path = '/')"));
}

#[rstest]
#[case(JCR_OPERATOR_EQUAL_TO, "=")]
#[case(JCR_OPERATOR_GREATER_THAN, ">")]
#[case(JCR_OPERATOR_GREATER_THAN_OR_EQUAL_TO, ">=")]
#[case(JCR_OPERATOR_LESS_THAN, "<")]
#[case(JCR_OPERATOR_LESS_THAN_OR_EQUAL_TO, "<=")]
#[case(JCR_OPERATOR_NOT_EQUAL_TO, "!=")]
#[case(JCR_OPERATOR_LIKE, "LIKE")]
fn testQueryWithOperator(#[case] constant: &str, #[case] operator: &str) {
    let qom = factory();
    let constraint = compare(&*qom, "jcr:path", constant, "/");
    let sql = walk(&*qom, Some(constraint), &[]).unwrap();
    assert_eq!(sql, expected(&format!(" AND n0.path {operator} '/'")));
}

fn ascending(qom: &Qom, property: &str) -> Arc<dyn OrderingInterface> {
    let property = qom.property_value("nt:unstructured", property).unwrap();
    qom.ascending(&(property as _)).unwrap()
}

#[test]
fn testQueryWithPathOrder() {
    let qom = factory();
    let sql = walk(&*qom, None, &[ascending(&*qom, "jcr:path")]).unwrap();
    assert_eq!(sql, expected(" ORDER BY n0.path ASC"));
}

#[test]
fn testQueryWithOrderings() {
    let (connection, guard) = connection();
    let platform = block_on(connection.get_database_platform()).unwrap();
    let is_postgresql = platform.class().contains("PostgreSQL");
    drop(guard);
    let ordering = if is_postgresql {
        "CAST((xpath('//sv:property[@sv:name=\"foobar\"]/sv:value[1]/text()', \
         CAST(n0.numerical_props AS xml), \
         ARRAY[ARRAY['sv', 'http://www.jcp.org/jcr/sv/1.0']]))[1]::text AS DECIMAL) ASC, \
         (xpath('//sv:property[@sv:name=\"foobar\"]/sv:value[1]/text()', \
         CAST(n0.props AS xml), \
         ARRAY[ARRAY['sv', 'http://www.jcp.org/jcr/sv/1.0']]))[1]::text ASC"
    } else {
        "CAST(EXTRACTVALUE(n0.numerical_props, \
         '//sv:property[@sv:name=\"foobar\"]/sv:value[1]') AS DECIMAL) ASC, \
         EXTRACTVALUE(n0.props, '//sv:property[@sv:name=\"foobar\"]/sv:value[1]') ASC"
    };
    let qom = factory();
    let sql = walk(&*qom, None, &[ascending(&*qom, "foobar")]).unwrap();
    assert_eq!(sql, expected(&format!(" ORDER BY {ordering}")));
}

#[rstest]
#[case("/", "/%")]
#[case("/some/node", "/some/node/%")]
fn testDescendantQuery(#[case] path: &str, #[case] pattern: &str) {
    let qom = factory();
    let constraint = qom.descendant_node("nt:unstructured", path).unwrap();
    let sql = walk(&*qom, Some(constraint), &[]).unwrap();
    assert_eq!(sql, expected(&format!(" AND n0.path LIKE '{pattern}'")));
}

#[test]
fn testWalkOperand() {
    let operand = Length::new(Arc::new(PropertyValue::new("foo", "bar")));
    let node_types = NodeTypes::default();
    let (connection, _guard) = connection();
    let mut walker = QomWalker::new(&node_types, connection, Vec::new()).unwrap();
    let value = walker.walk_operand(&operand).unwrap();
    let part = "//sv:property[@sv:name=\"bar\"]/sv:value[1]/@length";
    assert!(value.contains(part), "{value}");
}

#[test]
fn testDescendantQueryTrailingSlash() {
    let qom = factory();
    let constraint = qom.descendant_node("nt:unstructured", "/some/node/");
    let error = walk(&*qom, Some(constraint.unwrap()), &[]).unwrap_err();
    assert!(InvalidQueryException::is_class_of(&error), "{error:?}");
}
