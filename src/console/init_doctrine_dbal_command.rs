//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Tools/Console/Command/InitDoctrineDbalCommand.php

use std::any::Any;
use std::sync::Arc;

use php2rs_compatibility_tools::value::{PhpArray, Thrown, Value};
use php2rs_doctrine_dbal::{Connection, Exception, ParameterTypes};
use symfony_console::command::command::{Command, CommandHandler};
use symfony_console::exception::{ConsoleError, Result};
use symfony_console::input::SuggestedValues;
use symfony_console::input::input::Input;
use symfony_console::input::input_option::{Shortcut, VALUE_NONE};
use symfony_console::output::output::OutputInterface;

use super::DoctrineDbalHelper;
use crate::support::{block_on, from_dbal};
use crate::{RepositorySchema, RepositorySchemaOptions};

const RETURN_CODE_NOT_DROP: i64 = 1;
const RETURN_CODE_NO_FORCE: i64 = 2;

const HELP: &str = "Prepare the database for Jackalope Doctrine-DBAL transport.
Processes the schema and either creates it directly in the database or generate the SQL output.";

/// Makes the tables of the content repository.
#[derive(Debug, Clone, Copy, Default)]
pub struct InitDoctrineDbalCommand;

impl InitDoctrineDbalCommand {
    /// The command.
    ///
    /// # Errors
    ///
    /// The errors of the console.
    pub fn command() -> Result<Command> {
        Command::with_handler(Self, None)
    }
}

fn error(error: &Exception) -> ConsoleError {
    ConsoleError::Thrown(from_dbal(error))
}

/// Where the SQL goes.
struct Target<'a> {
    connection: &'a Connection,
    output: &'a mut dyn OutputInterface,
    is_dump: bool,
}

impl Target<'_> {
    /// Writes the statements, or runs them until the first error.
    fn run(&mut self, statements: Vec<String>) -> Result<Option<Exception>> {
        for sql in statements {
            if self.is_dump {
                self.output.writeln(&sql)?;
                continue;
            }
            let params = PhpArray::new();
            let types = ParameterTypes::new();
            let result = block_on(self.connection.execute_statement(&sql, &params, &types));
            if let Err(error) = result {
                return Ok(Some(error));
            }
        }
        Ok(None)
    }
}

impl CommandHandler for InitDoctrineDbalCommand {
    fn class(&self) -> &'static str {
        "Jackalope\\Tools\\Console\\Command\\InitDoctrineDbalCommand"
    }

    fn configure(&mut self, command: &mut Command) -> Result<()> {
        command
            .set_name("jackalope:init:dbal")?
            .set_description("Prepare the database for Jackalope Doctrine-Dbal.")
            .set_help(HELP);
        for (name, description) in [
            ("force", "Set this parameter to execute this action"),
            (
                "dump-sql",
                "Instead of try to apply generated SQLs to the database, output them.",
            ),
            (
                "drop",
                "Drop any existing tables before trying to create the new tables.",
            ),
        ] {
            command.add_option(
                name,
                Shortcut::None,
                Some(VALUE_NONE),
                description,
                Value::Null,
                SuggestedValues::None,
            )?;
        }
        Ok(())
    }

    fn execute(
        &mut self,
        command: &mut Command,
        input: &mut Input,
        output: &mut dyn OutputInterface,
    ) -> Result<i64> {
        let helper: Arc<dyn Any + Send + Sync> = command.get_helper("jackalope-doctrine-dbal")?;
        let helper: Arc<DoctrineDbalHelper> = helper.downcast().map_err(|_| {
            let message = "jackalope-doctrine-dbal must be the DoctrineDbalHelper";
            ConsoleError::Thrown(Thrown::new("AssertionError", message, 0))
        })?;
        let connection = helper.get_connection();
        let is_dump = input.get_option("dump-sql")?.is_truthy();
        let is_forced = input.get_option("force")?.is_truthy();
        if !is_dump && !is_forced {
            output.write(
                "ATTENTION: This operation should not be executed in a production environment. \
                 Please use \"--force\" to execute the command.\n\n",
            )?;
            return Ok(RETURN_CODE_NO_FORCE);
        }

        let options = RepositorySchemaOptions::default();
        let schema = RepositorySchema::new(options, Some(Arc::clone(&connection)))
            .map_err(ConsoleError::Thrown)?;
        let platform =
            block_on(connection.get_shared_database_platform()).map_err(|e| error(&e))?;
        let mut target = Target {
            connection: &connection,
            output,
            is_dump,
        };
        let mut failure = if input.get_option("drop")?.is_truthy() {
            let statements = schema.to_drop_sql(&*platform).map_err(|e| error(&e))?;
            // The first table that does not exist ends this part.
            target.run(statements)?.filter(|error| {
                !is_forced
                    || !error.is_instance_of("Doctrine\\DBAL\\Exception\\TableNotFoundException")
            })
        } else {
            None
        };
        if failure.is_none() {
            let statements = schema.to_sql(&*platform).map_err(|e| error(&e))?;
            failure = target.run(statements)?;
        }
        if let Some(failure) = failure {
            // An exception of Doctrine DBAL is no `PDOException`. Thus only
            // a connection that gives the exception of PDO comes here.
            if failure.class() == "PDOException" && failure.sql_state() == Some("42S01") {
                target
                    .output
                    .write("\n<error>The tables already exist. Nothing was changed.</error>\n\n")?;
                return Ok(RETURN_CODE_NOT_DROP);
            }
            return Err(error(&failure));
        }
        if !is_dump {
            target
                .output
                .writeln("Jackalope Doctrine DBAL tables have been initialized successfully.")?;
        }
        Ok(0)
    }
}
