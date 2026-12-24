//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/RepositorySchema.php

use std::ops::Deref;
use std::sync::Arc;

use php2rs_compatibility_tools::value::{Key, PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::schema::{AbstractSchemaManager as _, Schema, SchemaConfig, Table};
use php2rs_doctrine_dbal::{Connection, Exception};
use php2rs_phpcr_phpcr::{ExceptionClass, RepositoryException};

use crate::database::{Database, wait};
use crate::support::{array, from_dbal, text};

/// The options of a [`RepositorySchema`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepositorySchemaOptions {
    /// Makes no foreign keys.
    pub disable_fk: bool,
}

/// The tables of the content repository.
///
/// PHP extends the class `Schema`. This has a [`Schema`], and gives its
/// methods by [`Deref`].
#[derive(Debug)]
pub struct RepositorySchema {
    schema: Schema,
    connection: Option<Arc<Connection>>,
}

impl Deref for RepositorySchema {
    type Target = Schema;

    fn deref(&self) -> &Schema {
        &self.schema
    }
}

/// `['length' => $length]`.
fn length(length: i64) -> PhpArray {
    array([("length", Value::Int(length))])
}

fn auto_increment() -> PhpArray {
    array([("autoincrement", Value::Bool(true))])
}

fn nullable() -> PhpArray {
    array([("notnull", Value::Bool(false))])
}

fn nullable_length(length: i64) -> PhpArray {
    array([
        ("length", Value::Int(length)),
        ("notnull", Value::Bool(false)),
    ])
}

/// Makes the tables.
struct Builder {
    schema: Schema,
    /// The largest length of a text in an index.
    index_length: i64,
    has_foreign_keys: bool,
}

impl RepositorySchema {
    /// Makes the schema. With a connection it uses the configuration of its
    /// schema manager, and [`RepositorySchema::reset`] can be called.
    ///
    /// # Errors
    ///
    /// The errors of the connection.
    pub fn new(
        options: RepositorySchemaOptions,
        connection: Option<Arc<Connection>>,
    ) -> Result<Self, Thrown> {
        let config = match &connection {
            Some(connection) => {
                let manager = wait(connection.create_schema_manager())?;
                Some(wait(manager.create_schema_config())?)
            }
            None => None,
        };
        Self::with_config(options, connection, config)
    }

    fn with_config(
        options: RepositorySchemaOptions,
        connection: Option<Arc<Connection>>,
        config: Option<SchemaConfig>,
    ) -> Result<Self, Thrown> {
        // An index in MySQL has at most 767 bytes, and `utf8mb4` has up to 4
        // bytes for a character.
        let is_utf8mb4 = connection.as_deref().is_some_and(|connection| {
            connection
                .get_params()
                .get(&Key::from("charset"))
                .is_some_and(|charset| text(charset).eq_ignore_ascii_case("utf8mb4"))
        });
        let schema = Schema::new(Vec::new(), Vec::new(), config, &[]);
        let mut builder = Builder {
            schema: schema.map_err(|error| from_dbal(&error))?,
            index_length: if is_utf8mb4 { 191 } else { 255 },
            has_foreign_keys: !options.disable_fk,
        };
        builder.build().map_err(|error| from_dbal(&error))?;
        Ok(Self {
            schema: builder.schema,
            connection,
        })
    }

    /// Adds the tables to another schema.
    ///
    /// # Errors
    ///
    /// The error for a table that the schema already has.
    pub fn add_to_schema(&self, schema: &mut Schema) -> Result<(), Thrown> {
        for table in self.schema.get_tables() {
            let added = schema
                .create_table(&table.get_name())
                .map_err(|error| from_dbal(&error))?;
            *added = table.clone();
        }
        Ok(())
    }

    /// Removes the tables, and makes them again.
    ///
    /// # Errors
    ///
    /// The errors of the database for a new table, or the error for a schema
    /// without a connection.
    pub fn reset(&self) -> Result<(), Thrown> {
        let Some(connection) = &self.connection else {
            return Err(RepositoryException::thrown(
                "Do not use RepositorySchema::reset when not instantiated with a connection",
            ));
        };
        let platform = wait(connection.get_shared_database_platform())?;
        let database = Database::new(Arc::clone(connection));
        let drop = self.schema.to_drop_sql(&*platform);
        for sql in drop.map_err(|error| from_dbal(&error))? {
            // The table possibly does not exist.
            let _ = database.execute_statement(&sql, &PhpArray::new());
        }
        let create = self.schema.to_sql(&*platform);
        for sql in create.map_err(|error| from_dbal(&error))? {
            database.execute_statement(&sql, &PhpArray::new())?;
        }
        Ok(())
    }
}

impl Builder {
    fn build(&mut self) -> Result<(), Exception> {
        self.add_namespaces_table()?;
        self.add_workspaces_table()?;
        self.add_nodes_table()?;
        self.add_internal_index_types_table()?;
        self.add_binary_data_table()?;
        self.add_nodes_references_table()?;
        self.add_nodes_weakreferences_table()?;
        self.add_type_nodes_table()?;
        self.add_type_props_table()?;
        self.add_type_childs_table()
    }

    /// The length of a text in an index, at most `length`.
    fn index_length(&self, length: i64) -> i64 {
        self.index_length.min(length)
    }

    fn add_namespaces_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let namespace = self.schema.create_table("phpcr_namespaces")?;
        namespace.add_column("prefix", "string", &length(index_length))?;
        namespace.add_column("uri", "string", &length(255))?;
        namespace.set_primary_key(&["prefix"], None)?;
        Ok(())
    }

    fn add_workspaces_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let workspace = self.schema.create_table("phpcr_workspaces")?;
        workspace.add_column("name", "string", &length(index_length))?;
        workspace.set_primary_key(&["name"], None)?;
        Ok(())
    }

    fn add_nodes_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let nodes = self.schema.create_table("phpcr_nodes")?;
        nodes.add_column("id", "integer", &auto_increment())?;
        for name in [
            "path",
            "parent",
            "local_name",
            "namespace",
            "workspace_name",
            "identifier",
            "type",
        ] {
            nodes.add_column(name, "string", &length(index_length))?;
        }
        nodes.add_column("props", "text", &PhpArray::new())?;
        nodes.add_column("numerical_props", "text", &nullable())?;
        nodes.add_column("depth", "integer", &PhpArray::new())?;
        nodes.add_column("sort_order", "integer", &nullable())?;
        nodes.set_primary_key(&["id"], None)?;
        nodes.add_unique_index(["path", "workspace_name"], None, PhpArray::new())?;
        nodes.add_unique_index(["identifier", "workspace_name"], None, PhpArray::new())?;
        nodes.add_index(["parent"], None, Vec::new(), PhpArray::new())?;
        nodes.add_index(["type"], None, Vec::new(), PhpArray::new())?;
        nodes.add_index(
            ["local_name", "namespace"],
            None,
            Vec::new(),
            PhpArray::new(),
        )?;
        Ok(())
    }

    fn add_internal_index_types_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let types = self.schema.create_table("phpcr_internal_index_types")?;
        types.add_column("type", "string", &length(index_length))?;
        types.add_column("node_id", "integer", &length(index_length))?;
        types.set_primary_key(&["type", "node_id"], None)?;
        Ok(())
    }

    fn add_binary_data_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let has_foreign_keys = self.has_foreign_keys;
        let binary = self.schema.create_table("phpcr_binarydata")?;
        binary.add_column("id", "integer", &auto_increment())?;
        binary.add_column("node_id", "integer", &PhpArray::new())?;
        binary.add_column("property_name", "string", &length(index_length))?;
        binary.add_column("workspace_name", "string", &length(index_length))?;
        binary.add_column("idx", "integer", &array([("default", Value::Int(0))]))?;
        binary.add_column("data", "blob", &PhpArray::new())?;
        binary.set_primary_key(&["id"], None)?;
        binary.add_unique_index(
            ["node_id", "property_name", "workspace_name", "idx"],
            None,
            PhpArray::new(),
        )?;
        if has_foreign_keys {
            add_node_key(binary, "node_id")?;
        }
        Ok(())
    }

    /// A table with the references of one type.
    fn add_references(&mut self, name: &str) -> Result<&mut Table, Exception> {
        let index_length = self.index_length(220);
        let references = self.schema.create_table(name)?;
        references.add_column("source_id", "integer", &PhpArray::new())?;
        references.add_column("source_property_name", "string", &length(index_length))?;
        references.add_column("target_id", "integer", &PhpArray::new())?;
        references.set_primary_key(&["source_id", "source_property_name", "target_id"], None)?;
        references.add_index(["target_id"], None, Vec::new(), PhpArray::new())?;
        Ok(references)
    }

    fn add_nodes_references_table(&mut self) -> Result<(), Exception> {
        let has_foreign_keys = self.has_foreign_keys;
        let references = self.add_references("phpcr_nodes_references")?;
        if has_foreign_keys {
            // The target has no key, because not all databases can check a
            // key at the end of the transaction.
            add_node_key(references, "source_id")?;
        }
        Ok(())
    }

    fn add_nodes_weakreferences_table(&mut self) -> Result<(), Exception> {
        let has_foreign_keys = self.has_foreign_keys;
        let references = self.add_references("phpcr_nodes_weakreferences")?;
        if has_foreign_keys {
            add_node_key(references, "source_id")?;
            add_node_key(references, "target_id")?;
        }
        Ok(())
    }

    fn add_type_nodes_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let types = self.schema.create_table("phpcr_type_nodes")?;
        types.add_column("node_type_id", "integer", &auto_increment())?;
        types.add_column("name", "string", &length(index_length))?;
        types.add_column("supertypes", "string", &length(255))?;
        for name in [
            "is_abstract",
            "is_mixin",
            "queryable",
            "orderable_child_nodes",
        ] {
            types.add_column(name, "boolean", &PhpArray::new())?;
        }
        types.add_column("primary_item", "string", &nullable_length(255))?;
        types.set_primary_key(&["node_type_id"], None)?;
        types.add_unique_index(["name"], None, PhpArray::new())?;
        Ok(())
    }

    fn add_type_props_table(&mut self) -> Result<(), Exception> {
        let index_length = self.index_length;
        let types = self.schema.create_table("phpcr_type_props")?;
        types.add_column("node_type_id", "integer", &PhpArray::new())?;
        types.add_column("name", "string", &length(index_length))?;
        for (name, r#type) in [
            ("protected", "boolean"),
            ("auto_created", "boolean"),
            ("mandatory", "boolean"),
            ("on_parent_version", "integer"),
            ("multiple", "boolean"),
            ("fulltext_searchable", "boolean"),
            ("query_orderable", "boolean"),
            ("required_type", "integer"),
            ("query_operators", "integer"),
        ] {
            types.add_column(name, r#type, &PhpArray::new())?;
        }
        types.add_column("default_value", "string", &nullable_length(255))?;
        types.set_primary_key(&["node_type_id", "name"], None)?;
        Ok(())
    }

    fn add_type_childs_table(&mut self) -> Result<(), Exception> {
        let types = self.schema.create_table("phpcr_type_childs")?;
        types.add_column("id", "integer", &auto_increment())?;
        types.add_column("node_type_id", "integer", &PhpArray::new())?;
        types.add_column("name", "string", &length(255))?;
        for (name, r#type) in [
            ("protected", "boolean"),
            ("auto_created", "boolean"),
            ("mandatory", "boolean"),
            ("on_parent_version", "integer"),
        ] {
            types.add_column(name, r#type, &PhpArray::new())?;
        }
        types.add_column("primary_types", "string", &length(255))?;
        types.add_column("default_type", "string", &nullable_length(255))?;
        types.set_primary_key(&["id"], None)?;
        Ok(())
    }
}

/// A foreign key to the nodes: the database also deletes the row of a deleted
/// node.
fn add_node_key(table: &mut Table, column: &str) -> Result<(), Exception> {
    table.add_foreign_key_constraint(
        "phpcr_nodes",
        &[column],
        &["id"],
        array([("onDelete", Value::from("CASCADE"))]),
        None,
    )?;
    Ok(())
}
