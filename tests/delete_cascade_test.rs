//! Upstream skips these tests on SQLite, because "Foreign keys are not
//! supported with sqlite". They need `JACKALOPE_TEST_URL`; without it they
//! pass with a note.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/DeleteCascadeTest.php

use std::env;

use php2rs_compatibility_tools::value::PhpString;
use php2rs_phpcr_phpcr::PropertyType;

use crate::support::{Fixture, Kind, add, try_set};

fn fixture() -> Option<Fixture> {
    if env::var_os("JACKALOPE_TEST_URL").is_none() {
        eprintln!("skipped: JACKALOPE_TEST_URL is not set");
        return None;
    }
    let fixture = Fixture::new(Kind::Client);
    let node = add(&fixture.root(), "node-a");
    let data = PhpString::from("foo");
    try_set(&node, "data", data, Some(PropertyType::BINARY)).unwrap();
    fixture.save();
    assert_eq!(binaries(&fixture), 1);
    Some(fixture)
}

fn binaries(fixture: &Fixture) -> usize {
    fixture.rows("SELECT * FROM phpcr_binarydata", &[]).len()
}

#[test]
fn testRemoveProperty() {
    let Some(fixture) = fixture() else { return };
    fixture.session.remove_item("/node-a/data").unwrap();
    fixture.save();
    assert_eq!(binaries(&fixture), 0);
}

#[test]
fn testRemovePropertyFromNode() {
    let Some(fixture) = fixture() else { return };
    let node = fixture.node("/node-a");
    node.get_property("data").unwrap().remove().unwrap();
    fixture.save();
    assert_eq!(binaries(&fixture), 0);
}

#[test]
fn testRemoveNode() {
    let Some(fixture) = fixture() else { return };
    fixture.node("/node-a").remove().unwrap();
    fixture.save();
    assert_eq!(binaries(&fixture), 0);
}
