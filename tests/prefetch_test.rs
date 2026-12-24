//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/PrefetchTest.php

use php2rs_compatibility_tools::value::Value;
use php2rs_jackalope_jackalope::{RawNode, RawValue};

use crate::support::{Fixture, Kind, add, set};

fn fixture() -> Fixture {
    let fixture = Fixture::new(Kind::Client);
    for parent in ["a", "b"] {
        let node = add(&fixture.root(), &format!("node-{parent}"));
        for child in ["a", "b"] {
            let name = format!("child-{child}");
            set(&add(&node, &name), "prop", format!("{parent}{child}"));
        }
    }
    fixture.save();
    fixture.transport.set_fetch_depth(1);
    fixture
}

fn assert_node(raw: &RawNode) {
    for name in ["child-a", "child-b"] {
        assert!(raw.get(name).is_some(), "The raw data is missing {name}");
    }
}

fn assert_child_node(raw: &RawNode, value: &str) {
    let expected = RawValue::Value(Value::from(value));
    assert_eq!(raw.get("prop"), Some(&expected));
}

#[test]
fn testGetNode() {
    assert_node(&fixture().transport.get_node("/node-a").unwrap());
}

#[test]
fn testGetNodes() {
    let paths = ["/node-a".to_owned(), "/node-b".to_owned()];
    let mut list = fixture().transport.get_nodes(&paths).unwrap();
    list.sort_by(|(first, _), (second, _)| first.cmp(second));
    let keys: Vec<_> = list.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        keys,
        [
            "/node-a",
            "/node-a/child-a",
            "/node-a/child-b",
            "/node-b",
            "/node-b/child-a",
            "/node-b/child-b",
        ]
    );
    assert_node(&list[0].1);
    assert_child_node(&list[1].1, "aa");
    assert_child_node(&list[2].1, "ab");
    assert_node(&list[3].1);
    assert_child_node(&list[4].1, "ba");
    assert_child_node(&list[5].1, "bb");
}
