//! The workspaces, the login and the transactions.
//!
//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Client.php

use std::any::Any;
use std::mem;
use std::sync::Arc;

use php2rs_compatibility_tools::value::{PhpArray, PhpString, Thrown, Value};
use php2rs_phpcr_phpcr::query::query_interface;
use php2rs_phpcr_phpcr::{
    CredentialsInterface, ExceptionClass, LoginException, NoSuchWorkspaceException,
    RepositoryException, repository_interface as descriptor,
};

use super::references::{DeletedNodes, References};
use super::{Parent, not_implemented};
use crate::database::wait;
use crate::support::{array, is_dbal_exception, is_exception, list};

/// The properties of the root node of a new workspace: none.
const ROOT_PROPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sv:node xmlns:mix="http://www.jcp.org/jcr/mix/1.0" xmlns:nt="http://www.jcp.org/jcr/nt/1.0" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:jcr="http://www.jcp.org/jcr/1.0" xmlns:sv="http://www.jcp.org/jcr/sv/1.0" xmlns:rep="internal" />"#;

/// A message with the message of the previous exception at its end.
pub fn message(text: impl Into<Vec<u8>>, error: &Thrown) -> PhpString {
    let mut message = text.into();
    message.extend_from_slice(error.message.as_bytes());
    PhpString::from(message)
}

/// `catch (\Exception $e) { throw new RepositoryException($text.$e->getMessage(), 0, $e); }`.
fn repository_exception(text: String) -> impl FnOnce(Thrown) -> Thrown {
    move |error| {
        if is_exception(&error) {
            RepositoryException::thrown_from(message(text, &error), 0, Some(error))
        } else {
            error
        }
    }
}

impl Parent<'_> {
    pub fn create_workspace(self, name: &str, src_workspace: Option<&str>) -> Result<(), Thrown> {
        if src_workspace.is_some() {
            return not_implemented(
                "Creating workspace as clone of existing workspace not supported",
            );
        }
        if self.this.workspace_exists(name)? {
            return Err(RepositoryException::thrown(format!(
                "Workspace '{name}' already exists"
            )));
        }
        self.database()
            .and_then(|database| {
                database.insert("phpcr_workspaces", &array([("name", Value::from(name))]))
            })
            .map_err(repository_exception(format!(
                "Couldn't create Workspace '{name}': "
            )))?;
        self.database()?.insert(
            "phpcr_nodes",
            &array([
                ("path", Value::from("/")),
                ("parent", Value::from("")),
                ("workspace_name", Value::from(name)),
                ("identifier", Value::from(self.client.generate_uuid())),
                ("type", Value::from("nt:unstructured")),
                ("local_name", Value::from("")),
                ("namespace", Value::from("")),
                ("props", Value::from(ROOT_PROPS)),
                ("depth", Value::Int(0)),
            ]),
        )
    }

    pub fn delete_workspace(self, name: &str) -> Result<(), Thrown> {
        if !self.this.workspace_exists(name)? {
            return Err(RepositoryException::thrown(format!(
                "Workspace '{name}' cannot be deleted as it does not exist"
            )));
        }
        for (table, column, text) in [
            (
                "phpcr_workspaces",
                "name",
                format!("Couldn't delete workspace '{name}': "),
            ),
            (
                "phpcr_nodes",
                "workspace_name",
                format!("Couldn't delete nodes in workspace '{name}': "),
            ),
            (
                "phpcr_binarydata",
                "workspace_name",
                format!("Couldn't delete binary data in workspace '{name}': "),
            ),
        ] {
            self.database()
                .and_then(|database| database.delete(table, &array([(column, Value::from(name))])))
                .map_err(repository_exception(text))?;
        }
        Ok(())
    }

    pub fn workspace_exists(self, workspace_name: &str) -> Result<bool, Thrown> {
        let query = "SELECT 1 FROM phpcr_workspaces WHERE name = ?";
        let params = PhpArray::list([Value::from(workspace_name)]);
        self.database()
            .and_then(|database| database.fetch_texts(query, &params))
            .map(|found| !found.is_empty())
            .map_err(|error| {
                if !is_dbal_exception(&error) {
                    return error;
                }
                if error.code == 1045 {
                    return LoginException::thrown(message(
                        "Access denied with your credentials: ",
                        &error,
                    ));
                }
                // Upstream compares the code with the text '42S02' for a
                // table that does not exist. The code of an exception of
                // Doctrine DBAL is a number, thus this is never true.
                RepositoryException::thrown_from(
                    message("Unexpected error talking to the backend: ", &error),
                    0,
                    Some(error),
                )
            })
    }

    pub fn get_accessible_workspace_names(self) -> Result<Vec<String>, Thrown> {
        self.database()?.fetch_texts(
            "SELECT DISTINCT name FROM phpcr_workspaces",
            &PhpArray::new(),
        )
    }

    pub fn login(
        self,
        credentials: Option<&Arc<dyn CredentialsInterface>>,
        workspace_name: Option<&str>,
    ) -> Result<String, Thrown> {
        if let Some(credentials) = credentials
            && !(&**credentials as &dyn Any).is::<super::SimpleCredentials>()
        {
            return Err(Thrown::new(
                "TypeError",
                "Cannot assign other credentials to property \
                 Jackalope\\Transport\\DoctrineDBAL\\Client::$credentials of type \
                 ?PHPCR\\SimpleCredentials",
                0,
            ));
        }
        let workspace_name = workspace_name
            .filter(|name| !name.is_empty() && *name != "0")
            .unwrap_or("default")
            .to_owned();
        {
            let mut state = self.state();
            state.credentials = credentials.cloned();
            state.workspace_name = Some(workspace_name.clone());
            if !state.check_login_on_server {
                return Ok(workspace_name);
            }
        }
        if !self.this.workspace_exists(&workspace_name)? {
            if workspace_name != "default" {
                return Err(NoSuchWorkspaceException::thrown(format!(
                    "Requested workspace: '{workspace_name}'"
                )));
            }
            self.this.create_workspace(&workspace_name, None)?;
        }
        self.state().is_logged_in = true;
        Ok(workspace_name)
    }

    pub fn logout(self) {
        let mut state = self.state();
        if mem::take(&mut state.is_logged_in)
            && let Some(connection) = state.connection.take()
        {
            connection.close();
        }
    }

    /// Makes the login that [`Parent::login`] did not make on the server.
    pub fn assert_logged_in(self) -> Result<(), Thrown> {
        let credentials = {
            let mut state = self.state();
            if state.is_logged_in {
                return Ok(());
            }
            if state.check_login_on_server {
                return Err(RepositoryException::thrown(
                    "You need to be logged in for this operation",
                ));
            }
            if state.workspace_name.is_some() {
                state.check_login_on_server = true;
            }
            state.credentials.clone()
        };
        let workspace_name = self.workspace_name()?;
        self.login(credentials.as_ref(), Some(&workspace_name))?;
        Ok(())
    }

    pub fn begin_transaction(self) -> Result<Option<String>, Thrown> {
        if self.client.is_in_transaction() {
            return Err(RepositoryException::thrown(
                "Begin transaction failed: transaction already open",
            ));
        }
        self.assert_logged_in()?;
        self.prepare_save().map_err(|error| {
            if is_exception(&error) {
                RepositoryException::thrown(message("Begin transaction failed: ", &error))
            } else {
                error
            }
        })?;
        self.state().is_in_transaction = true;
        Ok(None)
    }

    pub fn commit_transaction(self) -> Result<(), Thrown> {
        if !self.client.is_in_transaction() {
            return Err(RepositoryException::thrown(
                "Commit transaction failed: no transaction open",
            ));
        }
        self.assert_logged_in()?;
        self.state().is_in_transaction = false;
        self.commit().map_err(|error| {
            if is_exception(&error) {
                RepositoryException::thrown(message("Commit transaction failed: ", &error))
            } else {
                error
            }
        })?;
        self.state().original_namespaces = None;
        Ok(())
    }

    pub fn rollback_transaction(self) -> Result<(), Thrown> {
        if !self.client.is_in_transaction() {
            return Err(RepositoryException::thrown(
                "Rollback transaction failed: no transaction open",
            ));
        }
        self.assert_logged_in()?;
        self.state().is_in_transaction = false;
        self.roll_back().map_err(repository_exception(
            "Rollback transaction failed: ".to_owned(),
        ))?;
        let mut state = self.state();
        if let Some(namespaces) = state.original_namespaces.take() {
            state.namespaces = Some(namespaces);
        }
        drop(state);
        Ok(())
    }

    pub fn set_transaction_timeout(self, _seconds: i64) -> Result<(), Thrown> {
        self.assert_logged_in()?;
        not_implemented("Setting a transaction timeout is not yet implemented")
    }

    pub fn prepare_save(self) -> Result<(), Thrown> {
        wait(self.database()?.connection().begin_transaction())
    }

    fn commit(self) -> Result<(), Thrown> {
        wait(self.database()?.connection().commit())
    }

    fn roll_back(self) -> Result<(), Thrown> {
        wait(self.database()?.connection().roll_back())
    }

    pub fn finish_save(self) -> Result<(), Thrown> {
        let references = self.state().references_to_update.clone();
        self.sync_references(&references)?;
        self.forget_references();
        self.commit()
    }

    pub fn rollback_save(self) -> Result<(), Thrown> {
        self.forget_references();
        self.roll_back()
    }

    fn forget_references(self) {
        let mut state = self.state();
        state.references_to_update = References::new();
        state.references_to_delete = DeletedNodes::new();
    }
}

/// What the repository can do.
#[expect(clippy::too_many_lines, reason = "a list")]
pub fn repository_descriptors() -> PhpArray {
    let text = |text: &str| Value::from(text);
    array([
        (
            descriptor::IDENTIFIER_STABILITY,
            text(descriptor::IDENTIFIER_STABILITY_INDEFINITE_DURATION),
        ),
        (descriptor::REP_NAME_DESC, text("jackalope_doctrine_dbal")),
        (descriptor::REP_VENDOR_DESC, text("Jackalope Community")),
        (
            descriptor::REP_VENDOR_URL_DESC,
            text("http://github.com/jackalope"),
        ),
        (descriptor::REP_VERSION_DESC, text("1.1.0-DEV")),
        (
            descriptor::SPEC_NAME_DESC,
            text("Content Repository for PHP"),
        ),
        (descriptor::SPEC_VERSION_DESC, text("2.1")),
        (
            descriptor::NODE_TYPE_MANAGEMENT_AUTOCREATED_DEFINITIONS_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_INHERITANCE,
            text(descriptor::NODE_TYPE_MANAGEMENT_INHERITANCE_SINGLE),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_MULTIPLE_BINARY_PROPERTIES_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_MULTIVALUED_PROPERTIES_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_ORDERABLE_CHILD_NODES_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_OVERRIDES_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_PRIMARY_ITEM_NAME_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_PROPERTY_TYPES,
            Value::Bool(true),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_RESIDUAL_DEFINITIONS_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_SAME_NAME_SIBLINGS_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_UPDATE_IN_USE_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::NODE_TYPE_MANAGEMENT_VALUE_CONSTRAINTS_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::OPTION_ACCESS_CONTROL_SUPPORTED,
            Value::Bool(false),
        ),
        (descriptor::OPTION_ACTIVITIES_SUPPORTED, Value::Bool(false)),
        (descriptor::OPTION_BASELINES_SUPPORTED, Value::Bool(false)),
        (
            descriptor::OPTION_JOURNALED_OBSERVATION_SUPPORTED,
            Value::Bool(false),
        ),
        (descriptor::OPTION_LIFECYCLE_SUPPORTED, Value::Bool(false)),
        (descriptor::OPTION_LOCKING_SUPPORTED, Value::Bool(false)),
        (
            descriptor::OPTION_NODE_AND_PROPERTY_WITH_SAME_NAME_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::OPTION_NODE_TYPE_MANAGEMENT_SUPPORTED,
            Value::Bool(true),
        ),
        (descriptor::OPTION_OBSERVATION_SUPPORTED, Value::Bool(false)),
        (descriptor::OPTION_RETENTION_SUPPORTED, Value::Bool(false)),
        (
            descriptor::OPTION_SHAREABLE_NODES_SUPPORTED,
            Value::Bool(false),
        ),
        (
            descriptor::OPTION_SIMPLE_VERSIONING_SUPPORTED,
            Value::Bool(false),
        ),
        (descriptor::OPTION_TRANSACTIONS_SUPPORTED, Value::Bool(true)),
        (
            descriptor::OPTION_UNFILED_CONTENT_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::OPTION_UPDATE_MIXIN_NODETYPES_SUPPORTED,
            Value::Bool(true),
        ),
        (
            descriptor::OPTION_UPDATE_PRIMARY_NODETYPE_SUPPORTED,
            Value::Bool(true),
        ),
        (descriptor::OPTION_VERSIONING_SUPPORTED, Value::Bool(false)),
        (
            descriptor::OPTION_WORKSPACE_MANAGEMENT_SUPPORTED,
            Value::Bool(true),
        ),
        (descriptor::OPTION_XML_EXPORT_SUPPORTED, Value::Bool(true)),
        (descriptor::OPTION_XML_IMPORT_SUPPORTED, Value::Bool(true)),
        (
            descriptor::QUERY_FULL_TEXT_SEARCH_SUPPORTED,
            Value::Bool(true),
        ),
        (descriptor::QUERY_CANCEL_SUPPORTED, Value::Bool(false)),
        (descriptor::QUERY_JOINS, text(descriptor::QUERY_JOINS_NONE)),
        (
            descriptor::QUERY_LANGUAGES,
            list([query_interface::JCR_SQL2, query_interface::JCR_JQOM]),
        ),
        (
            descriptor::QUERY_STORED_QUERIES_SUPPORTED,
            Value::Bool(false),
        ),
        (descriptor::WRITE_SUPPORTED, Value::Bool(true)),
    ])
}
