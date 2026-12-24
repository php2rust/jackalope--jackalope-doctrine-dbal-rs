# jackalope-doctrine-dbal

A port of `jackalope/jackalope-doctrine-dbal` 2.0.3 (`4e807539`): the
Jackalope transport that keeps a content repository in a relational
database. MIT; source and tests copyright Liip and others. Unofficial, not
affiliated with or endorsed by the Jackalope project.

The transport works on `php2rs-doctrine-dbal`. Make the tables one time,
and get the repository from the factory:

```rust
use std::sync::Arc;

use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::DriverManager;
use php2rs_jackalope_jackalope_doctrine_dbal::{
    Parameters, RepositoryFactoryDoctrineDbal, RepositorySchema, RepositorySchemaOptions,
};
use php2rs_phpcr_phpcr::{
    CredentialsInterface, NodeInterface, RepositoryFactoryInterface, RepositoryInterface,
    SessionInterface, SimpleCredentials,
};

fn example(is_first_run: bool) -> Result<(), Thrown> {
    let params = PhpArray::from_iter([
        ("driver", Value::from("pdo_sqlite")),
        ("path", Value::from("phpcr.sqlite")),
    ]);
    let connection = Arc::new(DriverManager::get_connection(params, None).map_err(|error| {
        Thrown::new(error.class(), error.message().clone(), error.code())
    })?);
    let options = RepositorySchemaOptions::default();
    let schema = RepositorySchema::new(options, Some(Arc::clone(&connection)))?;
    if is_first_run {
        schema.reset()?;
    }

    let parameters = PhpArray::from(Parameters::new(connection));
    let repository = RepositoryFactoryDoctrineDbal.get_repository(Some(&parameters))?;
    let Some(repository) = repository else {
        return Ok(());
    };
    let credentials: Arc<dyn CredentialsInterface> = Arc::new(SimpleCredentials::new("admin", ""));
    let session = repository.login(Some(&credentials), Some("default"))?;
    let news = session.get_root_node()?.add_node("news", None)?;
    news.set_property("title", &Value::from("Hello"), None)?;
    session.save()
}
```

| Contract | Source | Evidence |
|---|---|---|
| `RepositoryFactoryDoctrineDbal`: the parameters, their checks and texts | `RepositoryFactoryDoctrineDBAL.php` | its tests |
| `Client`: nodes, properties, binaries, references, moves, copies, order, namespaces, workspaces, node types, transactions, queries | `DoctrineDBAL/Client.php` | `ClientTest`, `DeleteCascadeTest`, `PrefetchTest`; recorded scenarios |
| `CachedClient`: the caches `nodes`, `meta` and `query`, their keys, and when they are cleared | `DoctrineDBAL/CachedClient.php` | its tests; the recorded calls of the caches |
| `LoggingClient` | `DoctrineDBAL/LoggingClient.php` | the recorded calls of the logger |
| `RepositorySchema` | `DoctrineDBAL/RepositorySchema.php` | the tests of the command; all tests use the tables |
| `query::QomWalker`: SQL for SQLite, MySQL and PostgreSQL | `DoctrineDBAL/Query/QOMWalker.php` | `QOMWalkerTest`; the recorded SQL of 48 queries for each database |
| `util`, `xml_parser`, `xml_props_remover` | `DoctrineDBAL/Util/`, `XmlParser/`, `XmlPropsRemover/` | their tests |
| `console` (feature `console`): the command `jackalope:init:dbal`, the helper, and `application()`, which is `bin/jackalope` | `Tools/Console/`, `bin/jackalope` | the tests of the command |

The recorded scenarios (`tests/data/client.json`) are 1,542 steps in 36
scenarios. PHP and the port do them on SQLite. The tests compare each
answer, the content of the tables, and each statement with its parameters.

The tests use SQLite in memory. With `JACKALOPE_TEST_URL` they use a server:

```sh
JACKALOPE_TEST_URL='pdo-pgsql://postgres:postgres@127.0.0.1/jackalope?charset=utf8' \
    cargo test --all-features
```

They remove all data of Jackalope from that database. The features
`pdo_mysql` and `pdo_pgsql` add the drivers.

What PHP does in another way:

- The methods of Doctrine DBAL are `async`, and those of PHPCR are not. The
  transport waits in the thread for the result. All drivers of the port
  answer immediately.
- The transport does not keep a session alive. PHP reads the node types for a
  query from the last session, also after it ends. Here, when the last
  session ends, they come from the last one that is still there. A node type
  that the ended session registered is then not known if that other session
  read all node types before.
- `Parameters` makes the array of parameters for the factory, because an
  array of PHP cannot have an object of Rust (the connection, the caches,
  the logger, the generator of the identifiers) in it directly.
- `LoggingClient` gives the logger an object with the statement and the
  language for a query; PHP gives it the query. The paths of `getNodes()` are
  a list, without the keys.
- The caches get arrays of simple values, not serialized objects of PHP.
- An error in the SQL function `EXTRACTVALUE` (for an empty text, or for the
  document element) is a `DriverException` of Doctrine DBAL. PHP throws a
  `ValueError` or an `Error` through the statement.
- `bin/jackalope` loads `cli-config.php`, which makes the helper set. A Rust
  program makes the helper set and gives it to `console::application()`.

Kept as upstream has it:

- Of a property with many binary values, the update of a node keeps only the
  last one. To read the property is then a `LogicException`.
- `LOWER()` and `UPPER()` in a query are an `Error`: upstream calls methods
  that Doctrine DBAL 4 does not have.
- A node type of the user has no query operators, and its properties are not
  marked for the search or the order. Its definitions come two times when it
  has both properties and child nodes.
- The error when a transaction starts in a transaction: `save()` does not
  work after `begin()`.
- A `CachedClient` without the cache `nodes` has an `Error` in some
  operations.
- The methods that throw "not implemented" upstream do so here, for example
  the clone of a workspace.

Not reproduced, and so not claimed:

- The suite `phpcr/phpcr-api-tests`, which upstream runs from another
  package, is not ported. The scenarios examine the same areas.
- On Oracle, the program must set the middleware of Doctrine DBAL that
  changes the letters of the column names. Upstream does this without effect.
  The walker has no XPath for Oracle.
- MariaDB does not decode quotation marks in the name of a property when it
  sorts, as MySQL. Upstream has no tests on MariaDB.
- Dates are those that `php_date` reads. Another text is an exception of the
  class `Unsupported`.
- PHP uses the name of a property as a format text when it compares a
  property. A name with `%` then gives an error or another query. Here it is
  a usual name.
- The warnings of PHP.
