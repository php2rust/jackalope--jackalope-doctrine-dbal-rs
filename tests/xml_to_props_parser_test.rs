//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/XmlParser/XmlToPropsParserTest.php

use php2rs_compatibility_tools::value::{PhpArray, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::xml_parser::XmlToPropsParser;
use php2rs_jackalope_jackalope::RawNode;
use php2rs_phpcr_phpcr_utils::ValueConverter;

fn parse(xml: &str, names: Option<&[&str]>) -> RawNode {
    let names = names.map(|names| {
        names
            .iter()
            .map(|&name| name.to_owned())
            .collect::<Vec<_>>()
    });
    let parser = XmlToPropsParser::new(xml, ValueConverter, names.as_deref());
    parser.parse().unwrap()
}

fn assert_values(data: &RawNode, expected: &[(&str, &str)]) {
    for &(name, value) in expected {
        assert_eq!(data.value(name), Some(&Value::from(value)), "{name}");
    }
}

#[test]
fn testParseWithoutProps() {
    let data = parse(include_str!("data/without_props.xml"), None);
    assert_values(
        &data,
        &[
            ("jcr:primaryType", "nt:unstructured"),
            ("jcr:uuid", "0804f0c3-5250-4c2f-9d7e-7d0c99103026"),
            ("i18n:en-title", "My Title"),
        ],
    );
    let mixins = Value::Array(PhpArray::list([Value::from("sulu:page")]));
    assert_eq!(data.value("jcr:mixinTypes"), Some(&mixins));
}

#[test]
fn testParseWithProps() {
    let data = parse(include_str!("data/with_props.xml"), Some(&["jcr:uuid"]));
    for name in ["jcr:primaryType", "jcr:mixinTypes", "i18n:de-title"] {
        assert!(data.get(name).is_none(), "{name}");
    }
    let uuid = "0804f0c3-5250-4c2f-9d7e-7d0c99103026";
    assert_values(&data, &[("jcr:uuid", uuid)]);
}

#[test]
fn testParseWithoutSvValueNode() {
    let expected = [
        ("block_1_ref", "1922ec03-b5ed-40cf-856c-ecfb8eac12e2"),
        ("block_2_ref", "94c9aefe-faaa-4896-816b-5bfc575681f0"),
        ("block_3_ref", "a8ae4420-095b-4045-8775-b731cbae2fe1"),
        ("external_reference", "842e61c0-09ab-42a9-87c0-308ccc90e6f6"),
    ];
    let names = expected.map(|(name, _)| name);
    let data = parse(include_str!("data/without_sv_value.xml"), Some(&names));
    assert_values(&data, &expected);
}

#[test]
fn testParseEncoding() {
    let data = parse(include_str!("data/encoding.xml"), Some(&["ampersand"]));
    assert_values(&data, &[("ampersand", "foo & bar&baz")]);
}
