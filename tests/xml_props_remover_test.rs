//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/XmlPropsRemover/XmlPropsRemoverTest.php

use php2rs_compatibility_tools::value::{PhpArray, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::xml_parser::XmlToPropsParser;
use php2rs_jackalope_jackalope_doctrine_dbal::xml_props_remover::XmlPropsRemover;
use php2rs_jackalope_jackalope::RawNode;
use php2rs_phpcr_phpcr_utils::ValueConverter;

#[test]
fn testRemoveProps() {
    let names = [
        "i18n:en-title",
        "block_2_ref",
        "block_3_ref",
        "external_reference",
    ]
    .map(str::to_owned);
    let remover = XmlPropsRemover::new(include_str!("data/remove_props.xml"), &names);
    let xml = remover.remove_props().unwrap();
    for part in [
        "äüö?ß&lt;&gt;''&quot;=&quot;test",
        "&lt;&gt;:&amp;|öäü\"?\"ß'='",
    ] {
        assert!(xml.xml.contains(part), "{}", xml.xml);
    }

    let data = XmlToPropsParser::new(&xml.xml, ValueConverter, None)
        .parse()
        .unwrap();
    let mut expected = RawNode::new();
    for (name, value, r#type) in [
        ("jcr:primaryType", Value::from("nt:unstructured"), 7),
        (
            "jcr:mixinTypes",
            Value::Array(PhpArray::list([Value::from("sulu:page")])),
            7,
        ),
        (
            "jcr:uuid",
            Value::from("0804f0c3-5250-4c2f-9d7e-7d0c99103026"),
            1,
        ),
        ("ampersand", Value::from("foo & bar&baz"), 1),
        ("äüö?ß<>''\"=\"test", Value::from("<>:&|öäü\"?\"ß'='"), 1),
        (
            "block_1_ref",
            Value::from("1922ec03-b5ed-40cf-856c-ecfb8eac12e2"),
            9,
        ),
    ] {
        expected.set(name, value);
        expected.set(format!(":{name}"), Value::Int(r#type));
    }
    assert_eq!(data, expected);
    assert_eq!(xml.references, ["block_2_ref", "external_reference"]);
    assert_eq!(xml.weak_references, ["block_3_ref"]);
}
