//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/ClientTest.php
//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/CachedClientFunctionalTest.php

use std::sync::Arc;

use php2rs_compatibility_tools::value::Value;
use php2rs_phpcr_phpcr::query::qom::query_object_model_constants_interface::{
    JCR_JOIN_TYPE_INNER, JCR_OPERATOR_EQUAL_TO,
};
use php2rs_phpcr_phpcr::query::qom::{
    ConstraintInterface, QueryObjectModelFactoryInterface, SourceInterface,
};
use php2rs_phpcr_phpcr::query::query_interface::JCR_SQL2;
use php2rs_phpcr_phpcr::query::{Prefetch, QueryResultInterface};
use php2rs_phpcr_phpcr::{NodeInterface, PropertyType, property_value};
use rstest::rstest;

use crate::support::{Fixture, Kind, add, set, try_set};

#[rstest]
fn testQueryNodes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let article = add(&fixture.root(), "article");
    set(&article, "foo", "bar");
    set(&article, "bar", "baz");
    fixture.save();

    let workspace = fixture.session.get_workspace().unwrap();
    let manager = workspace.get_query_manager().unwrap();
    let count = |statement| {
        let query = manager.create_query(statement, JCR_SQL2).unwrap();
        let nodes = query.execute().unwrap().get_nodes(Prefetch::None).unwrap();
        nodes.map(Result::unwrap).count()
    };
    assert_eq!(count("SELECT * FROM [nt:unstructured]"), 2);
    assert_eq!(
        count("SELECT * FROM [nt:unstructured] WHERE foo = \"bar\""),
        1
    );
}

/// Registers the node type `test` and makes the node `/document`, which has
/// this type.
fn document(fixture: &Fixture) -> Arc<dyn NodeInterface> {
    let workspace = fixture.session.get_workspace().unwrap();
    let ntm = workspace.get_node_type_manager().unwrap();
    let template = ntm.create_node_type_template(None).unwrap();
    template.set_name("test");
    template.set_declared_super_type_names(&["nt:unstructured".to_owned()]);
    ntm.register_node_type(&(template as _), true).unwrap();
    fixture.root().add_node("document", Some("test")).unwrap()
}

/// Makes the property `name` of the document a reference to the node
/// `/$name`.
fn refer(fixture: &Fixture, document: &Arc<dyn NodeInterface>, name: &str) {
    let node = fixture.node(&format!("/{name}"));
    let uuid = property_value(node.get_property("jcr:uuid").unwrap());
    try_set(document, name, uuid, Some(PropertyType::WEAKREFERENCE)).unwrap();
}

fn qom_factory(fixture: &Fixture) -> Arc<dyn QueryObjectModelFactoryInterface> {
    let workspace = fixture.session.get_workspace().unwrap();
    let manager = workspace.get_query_manager().unwrap();
    manager.get_qom_factory().unwrap()
}

/// The left side and the selector `selector`, with the condition
/// `d.$property = $selector.jcr:uuid`.
fn join_reference(
    qom: &dyn QueryObjectModelFactoryInterface,
    left: &Arc<dyn SourceInterface>,
    selector: &str,
    property: &str,
) -> Arc<dyn SourceInterface> {
    let right = qom.selector(selector, "nt:unstructured").unwrap();
    let condition = qom
        .equi_join_condition("d", property, selector, "jcr:uuid")
        .unwrap();
    qom.join(left, &(right as _), JCR_JOIN_TYPE_INNER, &(condition as _))
        .unwrap()
}

fn assert_one_row(result: &dyn QueryResultInterface) {
    let rows = result.get_iterator().unwrap();
    assert_eq!(rows.map(Result::unwrap).count(), 1);
}

#[rstest]
fn testNestedJoinForDifferentDocumentTypes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let document_node = document(&fixture);
    let category = add(&fixture.root(), "category");
    category.add_mixin("mix:referenceable").unwrap();
    fixture.save();
    let child = document_node
        .add_node("document_child", Some("nt:unstructured"))
        .unwrap();
    set(&child, "title", "someChild");
    set(&child, "locale", "en");
    set(&fixture.node("/category"), "title", "someCategory");
    refer(&fixture, &document_node, "category");
    fixture.save();

    let qom = qom_factory(&fixture);
    let documents = qom.selector("d", "test").unwrap();
    let join = join_reference(&*qom, &(documents as _), "c", "category");
    let children = qom.selector("dt", "nt:base").unwrap();
    let condition = qom.child_node_join_condition("dt", "d").unwrap();
    let from = qom
        .join(
            &join,
            &(children as _),
            JCR_JOIN_TYPE_INNER,
            &(condition as _),
        )
        .unwrap();
    let equal = |name: &str| -> Arc<dyn ConstraintInterface> {
        let value: Value = child.get_property(name).unwrap().get_value().unwrap();
        let property = qom.property_value("dt", name).unwrap();
        let literal = qom.literal(&value).unwrap();
        qom.comparison(&(property as _), JCR_OPERATOR_EQUAL_TO, &(literal as _))
            .unwrap()
    };
    let r#where = qom
        .and_constraint(&equal("title"), &equal("locale"))
        .unwrap();
    let query = qom
        .create_query(&(from as _), Some(&(r#where as _)), &[], &[])
        .unwrap();
    assert_one_row(&*query.execute().unwrap());
}

#[rstest]
fn testMultiJoiningReferencedDocuments(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let document_node = document(&fixture);
    for name in ["category", "group"] {
        let node = add(&fixture.root(), name);
        node.add_mixin("mix:referenceable").unwrap();
    }
    fixture.save();
    set(&fixture.node("/category"), "title", "someCategory");
    set(&fixture.node("/group"), "title", "someGroup");
    refer(&fixture, &document_node, "category");
    refer(&fixture, &document_node, "group");
    fixture.save();

    let qom = qom_factory(&fixture);
    let documents = qom.selector("d", "test").unwrap();
    let join = join_reference(&*qom, &(documents as _), "c", "category");
    let from = join_reference(&*qom, &join, "g", "group");
    let query = qom.create_query(&from, None, &[], &[]).unwrap();
    assert_one_row(&*query.execute().unwrap());
}
