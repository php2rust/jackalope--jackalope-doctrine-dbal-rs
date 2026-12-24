//! Scenarios as PHP 8.4.27 answers them (`tests/data/client.json`,
//! `oracle/recorders/client.php`), on SQLite in memory: the answers
//! and the statements for the database.
//!
//! Upstream: none

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::{fs, mem};

use php2rs_compatibility_tools::value::ops::to_int;
use php2rs_compatibility_tools::value::stream::temp_stream;
use php2rs_compatibility_tools::value::{PhpArray, PhpString, Thrown, Value};
use php2rs_jackalope_jackalope_doctrine_dbal::query::QomWalker;
use php2rs_jackalope_jackalope_doctrine_dbal::{
    CachedClient, Client, FullClient, LoggingClient, RepositorySchema, RepositorySchemaOptions,
    block_on,
};
use php2rs_doctrine_dbal::driver::BoxFuture;
use php2rs_doctrine_dbal::driver::pdo_sqlite::Driver;
use php2rs_doctrine_dbal::logging::Middleware;
use php2rs_doctrine_dbal::platforms::{
    MySQLPlatform, OraclePlatform, PostgreSQLPlatform, SQLitePlatform, SharedPlatform,
};
use php2rs_doctrine_dbal::{
    Configuration, Connection, ConnectionOverrides, DriverManager, Exception, ParameterTypes,
};
use php2rs_jackalope_jackalope::node_type::NodeTypeManager;
use php2rs_jackalope_jackalope::transport::TransportInterface;
use php2rs_jackalope_jackalope::transport::logging::LoggerInterface as CallLogger;
use php2rs_jackalope_jackalope::{Factory, Repository, RepositoryOptions, Session};
use php2rs_phpcr_phpcr::query::qom::SelectorInterface;
use php2rs_phpcr_phpcr::{
    CredentialsInterface, PropertyType, RepositoryInterface, SessionInterface, SimpleCredentials,
};
use php2rs_phpcr_phpcr_utils::ValueConverter;
use php2rs_phpcr_phpcr_utils::qom::Sql2ToQomQueryConverter;
use php2rs_compatibility_tools::regex::Pcre;
use psr_log::{Context, ContextValue, LogLevel, LoggerInterface as StatementLogger};
use psr_simple_cache::{CacheInterface, Throwable, Ttl};
use serde_json::Value as Json;

use crate::scenario_support::{Answer, Argument, Arguments, FAILURE, Object, Show, call, show_all};

static DATA: LazyLock<Json> =
    LazyLock::new(|| serde_json::from_str(include_str!("data/client.json")).unwrap());

/// The statements and the calls of a step.
#[derive(Debug, Default)]
struct Log(Mutex<Vec<String>>);

impl Log {
    fn add(&self, line: String) {
        self.0.lock().unwrap().push(line);
    }

    fn take(&self) -> Vec<String> {
        mem::take(&mut *self.0.lock().unwrap())
    }
}

/// The logger of the database gets the statements.
struct Statements(Arc<Log>);

impl StatementLogger for Statements {
    fn log(&self, _level: LogLevel, message: &str, context: Context) {
        let value = |name: &str| {
            let (_, value) = context.iter().find(|(key, _)| key == name)?;
            Some(match value {
                ContextValue::String(text) => Value::from(text.as_str()),
                ContextValue::Value(value) => value.clone(),
                ContextValue::Exception(error) => panic!("{error}"),
            })
        };
        let Some(Value::String(sql)) = value("sql") else {
            return self.0.add(message.to_owned());
        };
        let parameters = match value("params") {
            Some(Value::Array(list)) if !list.is_empty() => {
                format!(" {}", list.values().map(id).collect::<Vec<_>>().show())
            }
            _ => String::new(),
        };
        let sql = sql.to_string_lossy();
        let words: Vec<_> = sql.split_ascii_whitespace().collect();
        self.0.add(format!("{}{parameters}", words.join(" ")));
    }
}

/// The parameter, with an id as a number: PHP has a number or a text with
/// digits.
fn id(value: &Value) -> Value {
    match value {
        Value::String(text) if !text.is_empty() && text.iter().all(u8::is_ascii_digit) => {
            Value::Int(to_int(value))
        }
        value => value.clone(),
    }
}

impl CallLogger for Log {
    fn start_call(&self, method: &str, params: Option<PhpArray>, env: Option<PhpArray>) {
        self.add(format!("start {method} {} {}", params.show(), env.show()));
    }

    fn stop_call(&self) {
        self.add("stop".to_owned());
    }
}

/// A cache in memory that logs its keys.
struct LoggedCache {
    name: String,
    log: Arc<Log>,
    values: Mutex<HashMap<Vec<u8>, Value>>,
}

impl LoggedCache {
    fn log(&self, method: &str, key: &[u8]) {
        let key = String::from_utf8_lossy(key);
        self.log.add(format!("{} {method} {key}", self.name));
    }
}

impl CacheInterface for LoggedCache {
    fn get(&self, key: &[u8], default: Value) -> Result<Value, Throwable> {
        let value = self.values.lock().unwrap().get(key).cloned();
        let result = if value.is_some() { " hit" } else { " miss" };
        self.log("get", &[key, result.as_bytes()].concat());
        Ok(value.unwrap_or(default))
    }

    fn set(&self, key: &[u8], value: Value, _ttl: Option<Ttl>) -> Result<bool, Throwable> {
        self.log("set", key);
        self.values.lock().unwrap().insert(key.to_vec(), value);
        Ok(true)
    }

    fn delete(&self, key: &[u8]) -> Result<bool, Throwable> {
        self.log("delete", key);
        self.values.lock().unwrap().remove(key);
        Ok(true)
    }

    fn clear(&self) -> bool {
        self.log.add(format!("{} clear", self.name));
        self.values.lock().unwrap().clear();
        true
    }

    fn get_multiple(
        &self,
        _keys: &[&[u8]],
        _default: Value,
    ) -> Result<Vec<(Vec<u8>, Value)>, Throwable> {
        panic!("the transport has no such call")
    }

    fn set_multiple(
        &self,
        _values: &[(&[u8], Value)],
        _ttl: Option<Ttl>,
    ) -> Result<bool, Throwable> {
        panic!("the transport has no such call")
    }

    fn delete_multiple(&self, _keys: &[&[u8]]) -> Result<bool, Throwable> {
        panic!("the transport has no such call")
    }

    fn has(&self, key: &[u8]) -> Result<bool, Throwable> {
        Ok(self.values.lock().unwrap().contains_key(key))
    }
}

/// The connection for the SQL of a platform, without a server.
struct WantedPlatform(SharedPlatform);

impl ConnectionOverrides for WantedPlatform {
    fn quote(
        &self,
        _connection: &Connection,
        value: &[u8],
    ) -> Option<Result<PhpString, Exception>> {
        let value = String::from_utf8_lossy(value).replace('\'', "\'\'");
        Some(Ok(PhpString::from(format!("'{value}'").into_bytes())))
    }

    fn get_shared_database_platform<'a>(
        &'a self,
        _connection: &'a Connection,
    ) -> Option<BoxFuture<'a, Result<SharedPlatform, Exception>>> {
        let platform = Arc::clone(&self.0);
        Some(Box::pin(async move { Ok(platform) }))
    }
}

/// The tables with their columns, without the ids that differ.
#[rustfmt::skip]
const TABLES: &[(&str, &str)] = &[
    ("namespaces", "prefix, uri"),
    ("workspaces", "name"),
    ("nodes", "workspace_name, path, parent, local_name, namespace, identifier, type, props, numerical_props, depth, sort_order"),
    ("internal_index_types", "type, node_id"),
    ("binarydata", "node_id, property_name, workspace_name, idx, data"),
    ("nodes_references", "source_id, source_property_name, target_id"),
    ("nodes_weakreferences", "source_id, source_property_name, target_id"),
    ("type_nodes", "name, supertypes, is_abstract, is_mixin, queryable, orderable_child_nodes, primary_item"),
    ("type_props", "node_type_id, name, protected, auto_created, mandatory, on_parent_version, multiple, fulltext_searchable, query_orderable, required_type, query_operators, default_value"),
    ("type_childs", "node_type_id, name, protected, auto_created, mandatory, on_parent_version, primary_types, default_type"),
];

struct Scenario {
    connection: Arc<Connection>,
    client: Arc<dyn FullClient>,
    log: Arc<Log>,
    repository: Arc<Repository>,
    variables: HashMap<String, Object>,
    ids: Vec<String>,
    /// The file that the scenario imports.
    file: PathBuf,
}

fn nothing() -> Answer {
    Answer {
        text: "null".to_owned(),
        object: None,
    }
}

#[expect(clippy::unnecessary_wraps, reason = "the end of a call")]
fn ready(value: &impl Show) -> Result<Answer, Thrown> {
    Ok(Answer {
        text: value.show(),
        object: None,
    })
}

/// The rows of a query.
fn rows(connection: &Connection, sql: &str) -> Result<Vec<PhpArray>, Thrown> {
    let (params, types) = (PhpArray::new(), ParameterTypes::new());
    let rows = connection.fetch_all_numeric(sql, &params, &types);
    block_on(rows).map_err(|error| Thrown::new(error.class(), error.message().clone(), 0))
}

fn text(json: &Json) -> String {
    json.as_str().unwrap().to_owned()
}

fn texts(json: &Json) -> Vec<String> {
    json.as_array().unwrap().iter().map(text).collect()
}

/// A value of JSON that has no objects.
fn plain(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::from(*value),
        Json::Number(number) => number
            .as_i64()
            .map_or_else(|| Value::from(number.as_f64().unwrap()), Value::from),
        Json::String(value) => Value::from(value.as_str()),
        Json::Array(_) | Json::Object(_) => panic!("{json} is not a plain value"),
    }
}

impl Scenario {
    fn new(name: &str, options: &Json) -> Self {
        let option = |name: &str| options[name].as_bool().unwrap_or(true);
        let log = Arc::new(Log::default());
        let mut configuration = Configuration::default();
        let statements = Arc::new(Statements(Arc::clone(&log)));
        configuration.set_middlewares(vec![Arc::new(Middleware::new(statements))]);
        let params = PhpArray::from_iter([
            ("driver", Value::from("pdo_sqlite")),
            ("memory", Value::Bool(true)),
        ]);
        let connection = DriverManager::get_connection(params, Some(configuration)).unwrap();
        let connection = Arc::new(connection);
        let schema = RepositorySchema::new(
            RepositorySchemaOptions::default(),
            Some(Arc::clone(&connection)),
        );
        schema.unwrap().reset().unwrap();

        let factory = Factory::new();
        let client: Arc<dyn FullClient> = if options["caches"].is_array() {
            let caches = texts(&options["caches"]).into_iter().map(|name| {
                let cache: Arc<dyn CacheInterface> = Arc::new(LoggedCache {
                    name: name.clone(),
                    log: Arc::clone(&log),
                    values: Mutex::default(),
                });
                (name, cache)
            });
            Arc::new(CachedClient::new(factory, Arc::clone(&connection), caches.collect()).unwrap())
        } else {
            Arc::new(Client::new(factory, Arc::clone(&connection)))
        };
        client.create_workspace("default", None).unwrap();
        client.create_workspace("other", None).unwrap();
        let transport: Arc<dyn TransportInterface> = if options["logger"] == true {
            let logger = Arc::clone(&log) as _;
            Arc::new(LoggingClient::new(Arc::clone(&client), logger))
        } else {
            Arc::clone(&client) as _
        };
        let repository = Repository::new(
            Some(Factory::new()),
            Arc::clone(&transport),
            RepositoryOptions {
                transactions: option("transactions"),
                stream_wrapper: true,
                auto_last_modified: option("jackalope.auto_lastmodified"),
            },
        );
        let file = format!("import-{}.xml", name.replace(' ', "-"));
        let mut scenario = Self {
            connection,
            client,
            log,
            variables: HashMap::from([
                (
                    "repository".to_owned(),
                    Object::Repository(Arc::clone(&repository)),
                ),
                ("transport".to_owned(), Object::Transport(transport)),
            ]),
            repository,
            ids: Vec::new(),
            file: PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(file),
        };
        scenario.login("session", "admin", None).unwrap();
        scenario
    }

    fn login(&mut self, name: &str, user: &str, workspace: Option<&str>) -> Result<(), Thrown> {
        let mut credentials = SimpleCredentials::new(user, "password");
        credentials.set_attribute("color", Value::from("blue"))?;
        let credentials: Arc<dyn CredentialsInterface> = Arc::new(credentials);
        let session = self.repository.login(Some(&credentials), workspace)?;
        let workspace = session.get_workspace()?;
        let session = (session as Arc<dyn Any + Send + Sync>)
            .downcast::<Session>()
            .unwrap();
        self.variables
            .insert(name.to_owned(), Object::Session(session));
        self.variables
            .insert("workspace".to_owned(), Object::Workspace(workspace));
        Ok(())
    }

    fn argument(&self, json: &Json) -> Argument {
        match json {
            Json::String(name) if name.starts_with('$') => {
                Argument::Object(self.variables[&name[1..]].clone())
            }
            Json::Array(list) => {
                Argument::List(list.iter().map(|json| self.argument(json)).collect())
            }
            Json::Object(object) => {
                let (kind, content) = object.iter().next().unwrap();
                let content = text(content);
                match kind.as_str() {
                    "date" => {
                        let date = ValueConverter
                            .convert_type(
                                &Value::from(content),
                                PropertyType::DATE,
                                PropertyType::UNDEFINED,
                            )
                            .unwrap();
                        Argument::Value(date)
                    }
                    "stream" => Argument::Object(Object::Stream(temp_stream(content.as_bytes()))),
                    "file" => {
                        fs::write(&self.file, content).unwrap();
                        Argument::Value(Value::from(self.file.to_str().unwrap()))
                    }
                    _ => panic!("unknown argument {kind}"),
                }
            }
            json => Argument::Value(plain(json)),
        }
    }

    fn call(&mut self, target: &str, method: &str, json: &[Json]) -> Result<Answer, Thrown> {
        match (target, method) {
            ("new", "session") => {
                self.login(&text(&json[0]), &text(&json[1]), json[2].as_str())?;
            }
            ("new", "stream") => {
                let Argument::Object(stream) = self.argument(&json[0]) else {
                    panic!("not a stream");
                };
                return Ok(Answer {
                    text: stream.show(),
                    object: Some(stream),
                });
            }
            ("transport", "getSupportedQueryLanguages") => {
                return ready(&self.client.get_supported_query_languages()?);
            }
            ("transport", "assertValidName") => {
                return ready(&self.client.assert_valid_name(&text(&json[0]))?);
            }
            ("sql", "query") => {
                let connection = self.client.get_connection()?;
                return ready(&rows(&connection, &text(&json[0]))?);
            }
            ("db", "dump") => return ready(&self.dump()?),
            ("walker", "sql") => return self.walk(json),
            _ => {
                let arguments = json.iter().map(|json| self.argument(json)).collect();
                let object = self.variables[target].clone();
                return call(&object, method, &Arguments(arguments));
            }
        }
        Ok(nothing())
    }

    /// The content of the tables.
    fn dump(&self) -> Result<Vec<String>, Thrown> {
        let mut lines = Vec::new();
        for (table, columns) in TABLES {
            let sql = format!("SELECT {columns} FROM phpcr_{table} ORDER BY {columns}");
            let rows = rows(&self.connection, &sql)?;
            lines.extend(rows.iter().map(|row| format!("{table} {}", row.show())));
        }
        Ok(lines)
    }

    /// The SQL that the walker makes of a query for a platform.
    fn walk(&self, json: &[Json]) -> Result<Answer, Thrown> {
        let platform: SharedPlatform = match json[0].as_str().unwrap() {
            "mysql" => Arc::new(MySQLPlatform::default()),
            "postgresql" => Arc::new(PostgreSQLPlatform::default()),
            "sqlite" => Arc::new(SQLitePlatform::default()),
            "oracle" => Arc::new(OraclePlatform::default()),
            name => panic!("no platform {name}"),
        };
        let Object::Session(session) = &self.variables["session"] else {
            panic!("no session");
        };
        let workspace = session.get_workspace()?;
        let qom = workspace.get_query_manager()?.get_qom_factory()?;
        let query = Sql2ToQomQueryConverter::new(qom, None).parse(&text(&json[1]))?;
        let types = workspace.get_node_type_manager()?;
        let types = (types as Arc<dyn Any + Send + Sync>)
            .downcast::<NodeTypeManager>()
            .unwrap();
        let connection = Connection::with_overrides(
            PhpArray::new(),
            Arc::new(Driver),
            None,
            Arc::new(WantedPlatform(platform)),
        );
        let namespaces = self.client.get_namespaces()?;
        let mut walker = QomWalker::new(&*types, Arc::new(connection), namespaces)?;
        let limit = |index: usize| json.get(index).and_then(Json::as_i64);
        let query = walker.walk_qom_query(&*query, limit(2), limit(3))?;
        let selectors: Vec<_> = query
            .selectors
            .iter()
            .map(SelectorInterface::get_selector_name)
            .collect();
        let aliases: Vec<_> = query.aliases.into_iter().collect();
        let text = show_all(&[&selectors, &aliases, &query.sql]);
        Ok(Answer {
            text: format!("[{text}]"),
            object: None,
        })
    }

    /// The same text for each run.
    fn normal(&mut self, text: &str) -> String {
        static PATTERNS: LazyLock<[Pcre; 4]> = LazyLock::new(|| {
            [
                r"/20(2[4-9]|[3-9]\d)-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?([+-]\d\d:\d\d|Z)/",
                r"/\b(my:hint|my:|jcr:)\d+/",
                "/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/",
                "/token '[0-9a-f]{32}'/",
            ]
            .map(|pattern| Pcre::new(pattern.as_bytes()).unwrap())
        });
        let [date, random, uuid, token] = &*PATTERNS;
        let text = date.replace(text.as_bytes(), b"NOW").unwrap();
        let text = random.replace(&text, b"$1RANDOM").unwrap();
        let text = token.replace(&text, b"TOKEN").unwrap();
        let text = String::from_utf8(text).unwrap();
        let file = self.file.to_str().unwrap();
        let text = text
            .replace(&file.show().replace('"', ""), "FILE")
            .replace(file, "FILE");
        let text = uuid
            .replace_callback(text.as_bytes(), |groups| {
                let id = String::from_utf8(groups[0].unwrap().to_vec()).unwrap();
                let index = self.ids.iter().position(|known| *known == id);
                let index = index.unwrap_or_else(|| {
                    self.ids.push(id);
                    self.ids.len() - 1
                });
                format!("uuid{}", index + 1).into_bytes()
            })
            .unwrap();
        String::from_utf8(text).unwrap()
    }

    /// Does one step and gives the differences from the answers of PHP.
    fn step(&mut self, step: &Json) -> Option<String> {
        let command = step["step"].as_str().unwrap();
        let (variable, called) = command
            .split_once(" = ")
            .map_or((None, command), |(variable, called)| {
                (Some(variable), called)
            });
        let (target, method) = called.split_once('.').unwrap();
        self.log.take();
        let answer = self.call(target, method, step["arguments"].as_array().unwrap());
        let answer = FAILURE.take().map_or(answer, Err);
        let answer = match answer {
            Ok(answer) => {
                if let (Some(variable), Some(object)) = (variable, answer.object) {
                    self.variables.insert(variable.to_owned(), object);
                }
                answer.text
            }
            Err(thrown) => {
                format!(
                    "throws {}: {}",
                    thrown.class,
                    thrown.message.to_string_lossy()
                )
            }
        };
        let answer = self.normal(&answer);
        let log: Vec<_> = self
            .log
            .take()
            .iter()
            .map(|line| self.normal(line))
            .collect();
        let expected = step["answer"].as_str().unwrap();
        let expected_log = texts(&step["log"]);
        let mut differences = Vec::new();
        let limit = LIMITS.contains(&(command, answer.as_str()));
        if answer != expected && !limit {
            differences.push(format!("  answer {answer}\n  PHP    {expected}"));
        }
        if log != expected_log {
            let same = log.iter().zip(&expected_log);
            let same = same.take_while(|(line, expected)| line == expected);
            let same = same.count();
            let (log, expected_log) = (&log[same..], &expected_log[same..]);
            differences.push(format!("  log {log:#?}\n  PHP {expected_log:#?}"));
        }
        (!differences.is_empty()).then(|| {
            format!(
                "{command} {}\n{}",
                step["arguments"],
                differences.join("\n")
            )
        })
    }
}

/// The steps with another answer than PHP, for a reason that `docs/port.md`
/// gives: the step, and the answer of the port.
const LIMITS: &[(&str, &str)] = &[
    (
        "x.getDate",
        "throws Unsupported: date text not supported by this port: a",
    ),
    (
        "sql.query",
        "throws Doctrine\\DBAL\\Exception\\DriverException: An exception occurred while executing a \
         query: SQLSTATE[HY000]: General error: 1 DOMDocument::loadXML(): Argument #1 ($source) must \
         not be empty",
    ),
    (
        "sql.query",
        "throws Doctrine\\DBAL\\Exception\\DriverException: An exception occurred while executing a \
         query: SQLSTATE[HY000]: General error: 1 Call to a member function getNamedItem() on null",
    ),
];

/// Does the steps of a scenario.
#[track_caller]
fn check(name: &str) {
    let recorded = &DATA[name];
    let mut scenario = Scenario::new(name, &recorded["options"]);
    let steps = recorded["steps"].as_array().unwrap().iter();
    let differences: Vec<_> = steps.filter_map(|step| scenario.step(step)).collect();
    assert!(
        differences.is_empty(),
        "{name}:\n{}",
        differences.join("\n")
    );
}

macro_rules! scenarios {
    ($($test:ident: $name:literal,)*) => {
        const NAMES: &[&str] = &[$($name),*];

        $(#[test]
        fn $test() {
            check($name);
        })*
    };
}

scenarios! {
    login: "login",
    raw_reading: "raw reading",
    binaries: "binaries",
    reference_integrity: "reference integrity",
    copying: "copying",
    namespaces: "namespaces",
    user_node_types: "user node types",
    rollback: "rollback",
    mixins: "mixins",
    queries: "queries",
    walker: "walker",
    walker_on_another_platform: "walker on another platform",
    sqlite_functions: "sqlite functions",
    logger: "logger",
    cached: "cached",
    cached_without_nodes: "cached without nodes",
    reading: "reading",
    adding_nodes: "adding nodes",
    unknown_namespace: "unknown namespace",
    missing_child: "missing child",
    properties: "properties",
    references: "references",
    ordering: "ordering",
    moving: "moving",
    removing: "removing",
    refreshing: "refreshing",
    workspace: "workspace",
    node_types: "node types",
    transactions: "transactions",
    no_transactions: "no transactions",
    import_system_view: "import system view",
    import_document_view_without_texts: "import document view without texts",
    import_new_ids: "import new ids",
    import_remove_existing: "import remove existing",
    import_replace_existing: "import replace existing",
    import_throw: "import throw",
}

#[test]
fn each_scenario_has_a_test() {
    let recorded = DATA.as_object().unwrap().keys();
    let missing: Vec<_> = recorded
        .filter(|name| !NAMES.contains(&name.as_str()))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}
