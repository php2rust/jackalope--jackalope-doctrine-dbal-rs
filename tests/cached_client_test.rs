//! Upstream: jackalope/jackalope-doctrine-dbal tests/Transport/DoctrineDBAL/CachedClientTest.php

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use php2rs_compatibility_tools::value::object::StdClass;
use php2rs_compatibility_tools::value::{PhpArray, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::{CachedClient, Caches, KeySanitizer};
use php2rs_jackalope_jackalope::{Factory, RawNode};
use psr_simple_cache::{CacheInterface, Throwable, Ttl};

use crate::support::{Fixture, array_cache, connection};

/// A cache that takes each key.
///
/// The port of symfony/cache refuses `}{:0:a :sepytedon`. In PHP this check is
/// in an `assert()`, which has no effect in the configuration for production.
#[derive(Default)]
struct AnyKeyCache(Mutex<HashMap<Vec<u8>, Value>>);

impl CacheInterface for AnyKeyCache {
    fn get(&self, key: &[u8], default: Value) -> Result<Value, Throwable> {
        let value = self.0.lock().unwrap().get(key).cloned();
        Ok(value.unwrap_or(default))
    }

    fn set(&self, key: &[u8], value: Value, _ttl: Option<Ttl>) -> Result<bool, Throwable> {
        self.0.lock().unwrap().insert(key.to_vec(), value);
        Ok(true)
    }

    fn delete(&self, key: &[u8]) -> Result<bool, Throwable> {
        self.0.lock().unwrap().remove(key);
        Ok(true)
    }

    fn clear(&self) -> bool {
        self.0.lock().unwrap().clear();
        true
    }

    fn get_multiple(
        &self,
        _keys: &[&[u8]],
        _default: Value,
    ) -> Result<Vec<(Vec<u8>, Value)>, Throwable> {
        unreachable!("the client does not call this")
    }

    fn set_multiple(
        &self,
        _values: &[(&[u8], Value)],
        _ttl: Option<Ttl>,
    ) -> Result<bool, Throwable> {
        unreachable!("the client does not call this")
    }

    fn delete_multiple(&self, _keys: &[&[u8]]) -> Result<bool, Throwable> {
        unreachable!("the client does not call this")
    }

    fn has(&self, key: &[u8]) -> Result<bool, Throwable> {
        Ok(self.0.lock().unwrap().contains_key(key))
    }
}

/// One cache for the nodes and the metadata.
fn fixture(
    cache: Arc<dyn CacheInterface>,
) -> (Fixture, Arc<CachedClient>, Arc<dyn CacheInterface>) {
    let (connection, guard) = connection();
    let caches = Caches::from([
        ("nodes".to_owned(), Arc::clone(&cache)),
        ("meta".to_owned(), Arc::clone(&cache)),
    ]);
    let client = CachedClient::new(Factory::new(), Arc::clone(&connection), caches);
    let client = Arc::new(client.unwrap());
    let fixture = Fixture::with_transport(connection, guard, Arc::clone(&client) as _);
    (fixture, client, cache)
}

/// The cache gives the namespaces with the same types as the database.
#[test]
fn testArrayObjectIsConvertedToArray() {
    let (fixture, client, _) = fixture(array_cache());
    let namespaces = fixture.transport.get_namespaces().unwrap();
    assert!(namespaces.iter().any(|(prefix, _)| prefix == "jcr"));
    drop(client);
}

#[test]
fn testCacheHit() {
    let (fixture, _, cache) = fixture(array_cache());
    let node = StdClass::object(PhpArray::from_iter([("foo", Value::from("bar"))]));
    cache.set(b"nodes_3A+_2Ftest_2C+tests", node, None).unwrap();
    let mut expected = RawNode::new();
    expected.set("foo", "bar");
    assert_eq!(fixture.transport.get_node("/test").unwrap(), expected);
}

/// The default key sanitizer keeps the cache key compatible with PSR16.
#[test]
fn testDefaultKeySanitizer() {
    // Not allowed PSR16 keys.
    let result = KeySanitizer::default().sanitize(" :{}().@/\"\\");
    assert_eq!(result, "+_3A_7B_7D_28_29|_40_2F_22_5C");
}

#[test]
fn testCustomKeySanitizer() {
    let (fixture, client, cache) = fixture(Arc::<AnyKeyCache>::default());
    client.set_key_sanitizer(KeySanitizer::new(|key| key.chars().rev().collect()));
    fixture.transport.get_node_types(&[]).unwrap();
    assert!(cache.has(b"sepyt_edon").unwrap());
    assert!(cache.has(b"}{:0:a :sepytedon").unwrap());
}
