//! Helpers that many files use.
//!
//! Upstream: none

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use php2rs_compatibility_tools::value::{Key, PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::exception::ancestors;
use php2rs_phpcr_phpcr::exception;

/// `Doctrine\DBAL\Exception`.
const DBAL_EXCEPTION: &str = "Doctrine\\DBAL\\Exception";

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for the result of a call of Doctrine DBAL.
///
/// PHPCR and Jackalope are synchronous, and the methods of the connection are
/// `async`. All drivers of the port of Doctrine DBAL finish at the first
/// poll, thus this usually does not wait. For a driver that suspends, the
/// thread waits until the driver wakes it.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        thread::park();
    }
}

/// An exception of Doctrine DBAL with its class, message, code and previous
/// exceptions.
pub fn from_dbal(error: &php2rs_doctrine_dbal::Exception) -> Thrown {
    register(error.class());
    let mut thrown = Thrown::new(error.class(), error.message().clone(), error.code());
    thrown.previous = error
        .previous()
        .map(|previous| Box::new(from_dbal(previous)));
    thrown
}

/// Tells the list of exception classes the parents of a class of Doctrine
/// DBAL. The list has one parent for each class, thus the interfaces come
/// after the classes.
fn register(class: &str) {
    let (own, native): (Vec<&str>, Vec<&str>) = ancestors(class)
        .into_iter()
        .filter(|&ancestor| ancestor != DBAL_EXCEPTION)
        .partition(|ancestor| ancestor.contains('\\'));
    let is_dbal = ancestors(class).contains(&DBAL_EXCEPTION);
    let native = native.first().copied().unwrap_or("Exception");
    let mut child = class;
    for parent in own
        .into_iter()
        .chain(is_dbal.then_some(DBAL_EXCEPTION))
        .chain([native])
    {
        exception::register(child, parent);
        child = parent;
    }
}

/// Whether `catch (Doctrine\DBAL\Exception)` gets the error.
pub fn is_dbal_exception(thrown: &Thrown) -> bool {
    exception::is_a(&thrown.class, DBAL_EXCEPTION)
}

/// Whether `catch (\Exception)` gets the error.
pub fn is_exception(thrown: &Thrown) -> bool {
    !exception::is_a(&thrown.class, "Error")
}

/// The families of databases that this package knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// `AbstractMySQLPlatform`: MySQL and MariaDB.
    MySql,
    /// `PostgreSQLPlatform`.
    PostgreSql,
    /// `SQLitePlatform`.
    Sqlite,
    /// `OraclePlatform`.
    Oracle,
    /// Another one.
    Other,
}

impl Platform {
    /// The family of a platform class of Doctrine DBAL.
    pub fn of(class: &str) -> Self {
        let name = class.rsplit('\\').next().unwrap_or(class);
        let is = |family: &str| {
            name.get(..family.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(family))
        };
        if is("MySQL") || is("MariaDB") || is("AbstractMySQL") {
            Self::MySql
        } else if is("PostgreSQL") {
            Self::PostgreSql
        } else if is("SQLite") {
            Self::Sqlite
        } else if is("Oracle") {
            Self::Oracle
        } else {
            Self::Other
        }
    }
}

/// `"$value"` for a value of the database.
pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.to_string_lossy().into_owned(),
        other => other
            .to_php_string_or_stringable()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

/// `$row[$column]`, null for a column that does not exist.
pub fn column<'a>(row: &'a PhpArray, name: &str) -> &'a Value {
    row.get(&Key::from(name)).unwrap_or(&Value::Null)
}

/// `(string) $row[$column]`.
pub fn column_text(row: &PhpArray, name: &str) -> String {
    text(column(row, name))
}

/// A list of texts as a value.
pub fn list(texts: impl IntoIterator<Item = impl Into<Value>>) -> Value {
    Value::Array(PhpArray::list(texts.into_iter().map(Into::into)))
}

/// The array with these keys and values.
pub fn array<const N: usize>(entries: [(&str, Value); N]) -> PhpArray {
    entries.into_iter().collect()
}
