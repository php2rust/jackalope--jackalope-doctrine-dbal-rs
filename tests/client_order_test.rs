//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/ClientTest.php
//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/CachedClientFunctionalTest.php

use std::sync::Arc;

use php2rs_compatibility_tools::value::Value;
use php2rs_jackalope_jackalope_doctrine_dbal::block_on;
use php2rs_phpcr_phpcr::query::qom::DynamicOperandInterface;
use php2rs_phpcr_phpcr::query::qom::query_object_model_constants_interface::JCR_OPERATOR_NOT_EQUAL_TO;
use php2rs_phpcr_phpcr_utils::PathHelper;
use php2rs_phpcr_phpcr_utils::qom::QueryBuilder;
use rstest::rstest;

use crate::support::{Fixture, Kind, add, set};

type Properties<'a> = &'a [(&'a str, Value)];

fn run(
    kind: Kind,
    nodes: &[(&str, Properties<'_>)],
    property: &str,
    order_by: &str,
    expected: &[&str],
) {
    let fixture = Fixture::new(kind);
    let platform = block_on(fixture.connection.get_database_platform()).unwrap();
    let class = platform.class();
    if property.contains('"') && (class.contains("MySQL") || class.contains("MariaDB")) {
        // Upstream does not run this on MySQL, which does not decode the
        // quotes in an attribute. Upstream has no tests on MariaDB, which
        // does the same.
        return;
    }
    let root = fixture.root();
    for (name, properties) in nodes {
        let node = add(&root, name);
        for (name, value) in *properties {
            set(&node, name, value.clone());
        }
    }
    fixture.save();

    let workspace = fixture.session.get_workspace().unwrap();
    let qf = workspace
        .get_query_manager()
        .unwrap()
        .get_qom_factory()
        .unwrap();
    let operand =
        |name: &str| -> Arc<dyn DynamicOperandInterface> { qf.property_value("a", name).unwrap() };
    let mut qb = QueryBuilder::new(Arc::clone(&qf));
    qb.from(qf.selector("a", "nt:unstructured").unwrap());
    let literal = qf.literal(&Value::from("NULL")).unwrap();
    qb.r#where(
        qf.comparison(
            &operand(property),
            JCR_OPERATOR_NOT_EQUAL_TO,
            &(literal as _),
        )
        .unwrap(),
    );
    for item in order_by.split(',') {
        let mut parts = item.trim().split(' ');
        let name = parts.next().unwrap();
        let order = parts.next().unwrap_or("ASC");
        qb.add_order_by(&operand(name), order).unwrap();
    }

    let result = qb.get_query().unwrap().execute().unwrap();
    let names: Vec<_> = result
        .get_rows()
        .unwrap()
        .map(|row| {
            let node = row.unwrap().get_node(None).unwrap().unwrap();
            PathHelper::get_node_name(&node.get_path().unwrap()).unwrap()
        })
        .collect();
    assert_eq!(names, expected);
}

/// Three nodes with one property.
fn run_one<T: Into<Value>>(
    kind: Kind,
    property: &str,
    values: [T; 3],
    order_by: &str,
    expected: [&str; 3],
) {
    let values = values.map(|value| [(property, value.into())]);
    let [one, two, three] = &values;
    let nodes: [(&str, Properties<'_>); 3] = [("one", one), ("two", two), ("three", three)];
    run(kind, &nodes, property, order_by, &expected);
}

#[derive(Debug, Clone, Copy)]
enum Data {
    String,
    Long,
    /// Ensure that values are not cast as strings.
    Longs,
    Decimals,
    Mixed,
    /// A property with this name.
    Name(&'static str),
}

#[rstest]
fn testOrder(
    #[values(
        Data::String,
        Data::Long,
        Data::Longs,
        Data::Decimals,
        Data::Mixed,
        Data::Name("val\"ue"),
        Data::Name("val'ue"),
        Data::Name("val;ue")
    )]
    data: Data,
    #[values(Kind::Client, Kind::Cached)] kind: Kind,
) {
    let texts = ["AAA", "BBB", "CCC"];
    let descending = ["three", "two", "one"];
    match data {
        Data::String => run_one(kind, "value", texts, "value DESC", descending),
        Data::Long => run_one(kind, "value", [30, 20, 10], "value", descending),
        Data::Longs => {
            let expected = ["one", "three", "two"];
            run_one(kind, "value", [10, 100, 20], "value", expected);
        }
        Data::Decimals => {
            let expected = ["two", "three", "one"];
            run_one(kind, "value", [10.01, 0.01, 5.05], "value", expected);
        }
        Data::Mixed => {
            let node = |title: &str, value: f64| {
                [
                    ("title", Value::from(title)),
                    ("value", Value::Float(value)),
                ]
            };
            run(
                kind,
                &[
                    ("one", &node("AAA", 10.01)),
                    ("two", &node("AAA", 0.01)),
                    ("three", &node("CCC", 5.05)),
                    ("four", &node("BBB", 5.05)),
                ],
                "value",
                "title, value ASC",
                &["two", "one", "four", "three"],
            );
        }
        Data::Name(name) => run_one(kind, name, texts, &format!("{name} DESC"), descending),
    }
}
