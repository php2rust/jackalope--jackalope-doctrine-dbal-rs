//! The calls of Doctrine DBAL that the transport makes, without `async` and
//! with the exceptions of PHP.
//!
//! Upstream: none

use std::sync::Arc;

use php2rs_compatibility_tools::value::ops::to_int;
use php2rs_compatibility_tools::value::{Key, PhpArray, PhpString, Thrown, Value};
use php2rs_doctrine_dbal::{
    ArrayParameterType, Connection, Exception, ParameterType, ParameterTypes, WrapperParameterType,
};

use crate::support::{Platform, block_on, column, from_dbal, list, text};

/// The largest number of parameters that SQLite takes.
const SQLITE_MAXIMUM_IN_PARAM_COUNT: usize = 999;

/// The connection of the client.
#[derive(Debug, Clone)]
pub struct Database(Arc<Connection>);

/// Waits for the result of a call.
pub fn wait<T>(future: impl Future<Output = Result<T, Exception>>) -> Result<T, Thrown> {
    block_on(future).map_err(|error| from_dbal(&error))
}

/// The types of parameters by position.
pub fn types(types: impl IntoIterator<Item = WrapperParameterType>) -> ParameterTypes {
    (0..).map(Key::Int).zip(types).collect()
}

/// A list of numbers.
pub const INTEGERS: WrapperParameterType = WrapperParameterType::Array(ArrayParameterType::Integer);

/// A list of texts.
pub const STRINGS: WrapperParameterType = WrapperParameterType::Array(ArrayParameterType::String);

/// One text.
pub const STRING: WrapperParameterType = WrapperParameterType::Parameter(ParameterType::String);

impl Database {
    pub const fn new(connection: Arc<Connection>) -> Self {
        Self(connection)
    }

    pub const fn connection(&self) -> &Arc<Connection> {
        &self.0
    }

    /// The family of the database.
    pub fn platform(&self) -> Result<Platform, Thrown> {
        wait(self.0.get_database_platform()).map(|platform| Platform::of(platform.class()))
    }

    /// `quote($value)`.
    pub fn quote(&self, value: &str) -> Result<PhpString, Thrown> {
        wait(self.0.quote(value.as_bytes()))
    }

    /// `executeQuery($sql, $params)` for a statement without a result.
    pub fn execute_query(&self, sql: &str, params: &PhpArray) -> Result<(), Thrown> {
        self.execute_query_with(sql, params, &ParameterTypes::new())
    }

    /// `executeQuery($sql, $params, $types)` for a statement without a
    /// result.
    pub fn execute_query_with(
        &self,
        sql: &str,
        params: &PhpArray,
        types: &ParameterTypes,
    ) -> Result<(), Thrown> {
        wait(self.0.execute_query(sql, params, types)).map(drop)
    }

    /// `executeStatement($sql, $params)`.
    pub fn execute_statement(&self, sql: &str, params: &PhpArray) -> Result<(), Thrown> {
        wait(
            self.0
                .execute_statement(sql, params, &ParameterTypes::new()),
        )
        .map(drop)
    }

    /// `fetchOne()`; `None` also for `false`, null, 0 and an empty text.
    pub fn fetch_one(&self, sql: &str, params: &PhpArray) -> Result<Option<Value>, Thrown> {
        let value = wait(self.0.fetch_one(sql, params, &ParameterTypes::new()))?;
        Ok(value.filter(Value::is_truthy))
    }

    /// The first column of all rows, as text.
    pub fn fetch_texts(&self, sql: &str, params: &PhpArray) -> Result<Vec<String>, Thrown> {
        let values = wait(
            self.0
                .fetch_first_column(sql, params, &ParameterTypes::new()),
        )?;
        Ok(values.iter().map(text).collect())
    }

    /// `fetchAllAssociative($sql, $params)`.
    pub fn rows(&self, sql: &str, params: &PhpArray) -> Result<Vec<PhpArray>, Thrown> {
        self.rows_with(sql, params, &ParameterTypes::new())
    }

    /// `fetchAllAssociative($sql, $params, $types)`.
    pub fn rows_with(
        &self,
        sql: &str,
        params: &PhpArray,
        types: &ParameterTypes,
    ) -> Result<Vec<PhpArray>, Thrown> {
        wait(self.0.fetch_all_associative(sql, params, types))
    }

    /// The rows for a query with a long list in `IN (?)`.
    ///
    /// SQLite gets the list in parts. PHP adds the parts with `+=`, which
    /// ignores the rows at positions that the result already has. Upstream
    /// has this fault, and thus this port has it too.
    pub fn chunked_rows(
        &self,
        sql: &str,
        texts: &[String],
        params: impl Fn(Value) -> PhpArray,
        types: &ParameterTypes,
    ) -> Result<Vec<PhpArray>, Thrown> {
        let mut found = Vec::new();
        for chunk in self.chunks(texts)? {
            let params = params(list(chunk.iter().map(String::as_str)));
            let rows = self.rows_with(sql, &params, types)?;
            found.extend(rows.into_iter().skip(found.len()));
        }
        Ok(found)
    }

    /// The list in the parts that the database takes.
    pub fn chunks<'a, T>(
        &self,
        list: &'a [T],
    ) -> Result<impl Iterator<Item = &'a [T]> + use<'a, T>, Thrown> {
        let is_sqlite = self.platform()? == Platform::Sqlite;
        let size = if is_sqlite {
            SQLITE_MAXIMUM_IN_PARAM_COUNT
        } else {
            list.len().max(1)
        };
        // Other databases also get an empty list.
        let empty = (list.is_empty() && !is_sqlite).then_some(list);
        Ok(list.chunks(size).chain(empty))
    }

    /// `insert($table, $data)`.
    pub fn insert(&self, table: &str, data: &PhpArray) -> Result<(), Thrown> {
        self.insert_with(table, data, &ParameterTypes::new())
    }

    /// `insert($table, $data, $types)`.
    pub fn insert_with(
        &self,
        table: &str,
        data: &PhpArray,
        types: &ParameterTypes,
    ) -> Result<(), Thrown> {
        wait(self.0.insert(table, data, types)).map(drop)
    }

    /// `update($table, $data, $criteria)`.
    pub fn update(&self, table: &str, data: &PhpArray, criteria: &PhpArray) -> Result<(), Thrown> {
        wait(self.0.update(table, data, criteria, &ParameterTypes::new())).map(drop)
    }

    /// `delete($table, $criteria)`.
    pub fn delete(&self, table: &str, criteria: &PhpArray) -> Result<(), Thrown> {
        wait(self.0.delete(table, criteria, &ParameterTypes::new())).map(drop)
    }

    /// `lastInsertId()` as a number.
    pub fn last_insert_id(&self) -> Result<i64, Thrown> {
        wait(self.0.last_insert_id()).map(|id| to_int(&id))
    }
}

/// `$row[$column]` as a number.
pub fn number(row: &PhpArray, name: &str) -> i64 {
    to_int(column(row, name))
}
