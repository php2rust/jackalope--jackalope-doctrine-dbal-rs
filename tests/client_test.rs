//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/ClientTest.php
//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/CachedClientFunctionalTest.php

use php2rs_compatibility_tools::value::Value;
use php2rs_compatibility_tools::value::datetime::{DateTime, DateTimeImmutable, TimeZone};
use php2rs_jackalope_jackalope_doctrine_dbal::UuidGenerator;
use php2rs_phpcr_phpcr::{ExceptionClass, PropertyType, SessionInterface, ValueFormatException};
use php2rs_phpcr_phpcr_utils::{NodeHelper, UUIDHelper};
use rstest::rstest;

use crate::support::{Fixture, Kind, add, get, int, set, text, try_set};

#[rstest]
fn testAddNodeTypes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let workspace = fixture.session.get_workspace().unwrap();
    let ntm = workspace.get_node_type_manager().unwrap();
    let template = ntm.create_node_type_template(None).unwrap();
    template.set_name("phpcr:article");

    let property = ntm.create_property_definition_template().unwrap();
    property.set_name("headline");
    property.set_required_type(PropertyType::STRING);
    template.get_property_definition_templates().push(property);

    let node = ntm.create_node_definition_template().unwrap();
    node.set_name("article_content");
    node.set_default_primary_type_name(Some("nt:unstructured"));
    node.set_mandatory(true);
    template.get_node_definition_templates().push(node);

    drop(ntm.register_node_types(&[template], true).unwrap());

    let definition = ntm.get_node_type("phpcr:article").unwrap();
    assert_eq!(definition.get_name().as_deref(), Some("phpcr:article"));
    let properties = definition.get_declared_property_definitions();
    assert_eq!(properties.unwrap().len(), 1);
    let nodes = definition.get_declared_child_node_definitions();
    assert_eq!(nodes.unwrap().len(), 1);
}

#[rstest]
fn testReorderNodes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let topic = add(&fixture.root(), "topic");
    for page in ["page1", "page2", "page3", "page4", "page5"] {
        add(&topic, page);
    }
    fixture.save();

    topic.order_before("page3", Some("page1")).unwrap();
    topic.order_before("page4", None).unwrap();
    fixture.save();

    let sort_order = |name| {
        let rows = fixture.rows(
            "SELECT local_name, sort_order FROM phpcr_nodes n \
             WHERE n.local_name = :name AND n.parent = :parent ORDER BY n.sort_order ASC",
            &[("name", name), ("parent", "/topic")],
        );
        int(&rows[0], "sort_order")
    };
    assert_eq!(sort_order("page3"), 0);
    assert_eq!(sort_order("page4"), 4);

    let children = fixture.node("/topic").get_iterator().unwrap();
    let names: Vec<_> = children.map(|child| child.unwrap().0).collect();
    assert_eq!(names[0], "page3");
    assert_eq!(names[4], "page4");
}

fn depth(fixture: &Fixture, path: &str) -> i64 {
    let sql = "SELECT local_name, depth FROM phpcr_nodes n WHERE n.path = :path";
    int(&fixture.rows(sql, &[("path", path)])[0], "depth")
}

/// Test cases for depth set when adding nodes.
#[rstest]
fn testDepthOnAdd(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    add(&add(&fixture.root(), "topic"), "page1");
    fixture.save();
    assert_eq!(depth(&fixture, "/topic"), 1);
    assert_eq!(depth(&fixture, "/topic/page1"), 2);
}

/// Test cases for depth when moving nodes.
#[rstest]
fn testDepthOnMove(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let root = fixture.root();
    for (topic, page) in [
        ("topic1", "page1"),
        ("topic2", "page2"),
        ("topic3", "page3"),
    ] {
        add(&add(&root, topic), page);
    }
    fixture.save();

    let transport = &fixture.transport;
    transport
        .move_node_immediately("/topic2/page2", "/topic1/page1/page2")
        .unwrap();
    transport
        .move_node_immediately("/topic3", "/topic1/page1/page2/topic3")
        .unwrap();
    assert_eq!(depth(&fixture, "/topic1/page1/page2"), 3);
    assert_eq!(depth(&fixture, "/topic1/page1/page2/topic3/page3"), 5);
}

/// The texts are those that `json_decode()` gives for the escapes of
/// upstream: `\u10000` is U+1000 and a zero.
#[rstest]
#[case("This is valid too!\u{9}", true)]
#[case("This is valid", true)]
#[case("\u{D7FF}", true)]
#[case("This is on the edge, but valid too.\u{FFFD}", true)]
#[case("\u{1000}0", true)]
#[case("\u{10FF}FF", true)]
#[case("\u{1}", false)]
#[case("\u{2}", false)]
#[case("\u{3}", false)]
#[case("\u{8}", false)]
#[case("\u{FFFF}", false)]
fn testOutOfRangeCharacterOccurrence(
    #[case] string: &str,
    #[case] is_valid: bool,
    #[values(Kind::Client, Kind::Cached)] kind: Kind,
) {
    let fixture = Fixture::new(kind);
    let article = add(&fixture.root(), "article");
    let result = try_set(&article, "test", string, None).and_then(|_| fixture.session.save());
    if is_valid {
        result.unwrap();
        return;
    }
    let error = result.unwrap_err();
    assert!(ValueFormatException::is_class_of(&error), "{error:?}");
    let message = error.message.to_string_lossy().into_owned();
    assert!(message.contains("Invalid character detected"), "{message}");
}

#[rstest]
fn testDeleteMoreThanOneThousandNodes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let parent = add(&fixture.root(), "test-more-than-one-thousand");
    for i in 0..=1200 {
        add(&parent, &format!("node-{i}"));
    }
    fixture.save();
    NodeHelper::purge_workspace(&*fixture.session).unwrap();
    fixture.save();
    let rows = fixture.rows("SELECT path FROM phpcr_nodes WHERE path LIKE '/test%'", &[]);
    assert_eq!(rows, []);
}

#[rstest]
fn testDeleteProperties(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let node = add(&fixture.root(), "delete-properties");
    for i in 0..=1000 {
        set(&node, &format!("property-{i}"), format!("value-{i}"));
    }
    fixture.save();
    assert_eq!(node.get_properties(None).unwrap().count(), 1002);

    for i in 501..=1000 {
        // The value null removes the property.
        let _ = try_set(&node, &format!("property-{i}"), Value::Null, None);
    }
    fixture.save();
    fixture.session.refresh(false).unwrap();

    let node = fixture.node("/delete-properties");
    for i in 0..=1000 {
        let name = format!("property-{i}");
        assert_eq!(node.has_property(&name).unwrap(), i < 501, "{name}");
    }
}

/// The attributes `length` of the values of a property in the XML.
fn lengths(xml: &str, property: &str) -> Vec<i64> {
    let start = format!("<sv:property sv:name=\"{property}\"");
    let Some((_, rest)) = xml.split_once(&start) else {
        return Vec::new();
    };
    let (element, _) = rest.split_once("</sv:property>").unwrap();
    element
        .split("<sv:value")
        .skip(1)
        .map(|value| {
            let (_, length) = value.split_once("length=\"").unwrap();
            length.split_once('"').unwrap().0.parse().unwrap()
        })
        .collect()
}

#[rstest]
fn testPropertyLengthAttribute(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let node = add(&fixture.root(), "testLengthAttribute");
    let now = DateTime::object(DateTimeImmutable::now(TimeZone::Offset(0)));
    let data = [
        (
            "simpleString",
            Value::from("simplestring"),
            PropertyType::STRING,
            12,
        ),
        (
            "mbString",
            Value::from("stringMultibit漢"),
            PropertyType::STRING,
            17,
        ),
        ("long", Value::Int(42), PropertyType::LONG, 2),
        ("double", Value::Float(3.1415), PropertyType::DOUBLE, 6),
        ("decimal", Value::Float(3.141_592), PropertyType::DECIMAL, 8),
        ("date", now, PropertyType::DATE, 29),
        ("booleanTrue", Value::Bool(true), PropertyType::BOOLEAN, 1),
        ("booleanFalse", Value::Bool(false), PropertyType::BOOLEAN, 0),
        (
            "name",
            Value::from("nt:unstructured"),
            PropertyType::NAME,
            15,
        ),
        (
            "uri",
            Value::from("https://google.com"),
            PropertyType::URI,
            18,
        ),
        (
            "path",
            Value::from("/root/testLengthAttribute"),
            PropertyType::PATH,
            25,
        ),
    ];
    for (name, value, r#type, _) in &data {
        node.set_property(name, value, Some(*r#type)).unwrap();
    }
    fixture.save();

    let rows = fixture.rows(
        "SELECT props, numerical_props FROM phpcr_nodes WHERE path = :path",
        &[("path", "/testLengthAttribute")],
    );
    let props = text(&rows[0], "props");
    let numerical_props = text(&rows[0], "numerical_props");
    for (name, _, _, length) in data {
        let mut found = lengths(&props, name);
        if found.is_empty() {
            found = lengths(&numerical_props, name);
        }
        assert_eq!(found, [length], "{name}");
    }
}

/// `generateUuid()` is private. The identifier of a new node without
/// `jcr:uuid` comes from it.
#[rstest]
fn testUuid(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let identifier = |name: &str| {
        add(&fixture.root(), name);
        fixture.save();
        let path = format!("/{name}");
        let sql = "SELECT identifier FROM phpcr_nodes WHERE path = :path";
        text(&fixture.rows(sql, &[("path", &path)])[0], "identifier")
    };
    assert!(UUIDHelper::is_uuid(&identifier("first")));

    let generator = UuidGenerator::new(|| "like-a-uuid".to_owned());
    fixture.transport.set_uuid_generator(generator);
    assert_eq!(identifier("second"), "like-a-uuid");
}

#[rstest]
fn testMoveAndReplace(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let root = fixture.root();
    let topic1 = add(&root, "topic1");
    add(&topic1, "thisisanewnode");
    add(&topic1, "topic1Child");
    fixture.save();
    fixture.session.r#move("/topic1", "/topic2").unwrap();
    add(&root, "topic1");
    fixture.save();

    for path in [
        "/topic1",
        "/topic2",
        "/topic2/thisisanewnode",
        "/topic2/topic1Child",
    ] {
        let sql = "SELECT local_name FROM phpcr_nodes n WHERE n.path = :path";
        let rows = fixture.rows(sql, &[("path", path)]);
        assert_eq!(rows.len(), 1, "{path} does not exist in database");
    }
}

#[rstest]
fn testMoveNamespacedNodes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let topic1 = add(&fixture.root(), "jcr:topic1");
    add(&topic1, "jcr:thisisanewnode");
    add(&topic1, "jcr:topic1Child");
    fixture.save();
    fixture
        .session
        .r#move("/jcr:topic1", "/jcr:topic2")
        .unwrap();
    fixture.save();

    for (path, local_name) in [
        ("/jcr:topic2", "topic2"),
        ("/jcr:topic2/jcr:thisisanewnode", "thisisanewnode"),
        ("/jcr:topic2/jcr:topic1Child", "topic1Child"),
    ] {
        let rows = fixture.rows(
            "SELECT local_name FROM phpcr_nodes n \
             WHERE n.path = :path AND n.local_name = :local_name",
            &[("path", path), ("local_name", local_name)],
        );
        assert_eq!(rows.len(), 1, "{path} with {local_name} does not exist");
    }
}

#[rstest]
fn testCaseInsensativeRename(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    add(&fixture.root(), "topic");
    fixture.save();
    fixture.session.r#move("/topic", "/Topic").unwrap();
    fixture.save();
}

#[rstest]
fn testStoreTypes(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let node = add(&fixture.root(), "testStoreTypes");
    let data = [
        ("string_1", "string_1", PropertyType::STRING),
        ("string_2", "string_1", PropertyType::STRING),
        ("long_1", "10", PropertyType::LONG),
        ("long_2", "20", PropertyType::LONG),
        ("decimal_1", "10.0", PropertyType::DECIMAL),
        ("decimal_2", "20.0", PropertyType::DECIMAL),
    ];
    for (name, value, r#type) in data {
        try_set(&node, name, value, Some(r#type)).unwrap();
    }
    fixture.save();
    fixture.session.refresh(false).unwrap();
    for (name, ..) in data {
        assert!(node.has_property(name).unwrap(), "{name}");
    }
}

#[rstest]
fn testCopy(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let child1 = add(&fixture.root(), "child1");
    set(&child1, "string", "Hello");
    set(&child1, "number", 1234);
    fixture.save();
    let workspace = fixture.session.get_workspace().unwrap();
    workspace.copy("/child1", "/child2", None).unwrap();

    let rows = fixture.rows(
        "SELECT * FROM phpcr_nodes WHERE path = '/child1' OR path = '/child2'",
        &[],
    );
    assert_eq!(rows.len(), 2);
    for column in ["props", "numerical_props"] {
        assert_eq!(get(&rows[0], column), get(&rows[1], column));
    }
}

#[rstest]
fn testCopySiblingWithSamePrefix(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    for name in ["child1", "child1-2"] {
        let child = add(&fixture.root(), name);
        set(&child, "string", "Hello");
        set(&child, "number", 1234);
    }
    fixture.save();
    let workspace = fixture.session.get_workspace().unwrap();
    workspace.copy("/child1", "/child2", None).unwrap();

    let children = fixture.rows("SELECT * FROM phpcr_nodes WHERE path LIKE '/child%'", &[]);
    let mut paths: Vec<_> = children.iter().map(|child| text(child, "path")).collect();
    paths.sort_unstable();
    assert_eq!(paths, ["/child1", "/child1-2", "/child2"]);
}

/// The date value should not change when saving.
#[rstest]
fn testDate(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    let child1 = add(&fixture.root(), "child1");
    let zone = TimeZone::Offset(19_800);
    let date = DateTime::object(DateTimeImmutable::now(zone));
    let format = |date: &Value| {
        let date = date.as_object().unwrap();
        date.downcast_ref::<DateTime>().unwrap().format("c")
    };
    let before = format(&date);
    set(&child1, "date", date.clone());
    fixture.save();
    assert_eq!(format(&date), before);
}

/// All sessions of a repository share the transport. A query in one of them
/// works when the others end, whichever came last.
#[rstest]
fn query_works_after_another_session_ends(#[values(Kind::Client, Kind::Cached)] kind: Kind) {
    let fixture = Fixture::new(kind);
    add(&fixture.root(), "topic");
    fixture.save();
    let found = |session: &dyn SessionInterface| {
        let queries = session
            .get_workspace()
            .unwrap()
            .get_query_manager()
            .unwrap();
        let statement = "SELECT * FROM [nt:unstructured] WHERE NAME() = 'topic'";
        let query = queries.create_query(statement, "JCR-SQL2").unwrap();
        query.execute().unwrap().get_rows().unwrap().count()
    };

    let second = fixture.login();
    let third = fixture.login();
    drop(third);
    assert_eq!(found(&*fixture.session), 1);
    assert_eq!(found(&*second), 1);
    drop(second);
    assert_eq!(found(&*fixture.session), 1);
}
