//! The command and the helper for symfony/console.
//!
//! [`application`] gives the `jackalope` command line program
//! (`bin/jackalope`).
//!
//! Upstream: none

mod doctrine_dbal_helper;
mod init_doctrine_dbal_command;

use std::sync::Arc;

pub use doctrine_dbal_helper::DoctrineDbalHelper;
pub use init_doctrine_dbal_command::InitDoctrineDbalCommand;
use php2rs_phpcr_phpcr_utils::console::command::{
    NodeDumpCommand, NodeMoveCommand, NodeRemoveCommand, NodeTouchCommand, NodeTypeListCommand,
    NodeTypeRegisterCommand, WorkspaceCreateCommand, WorkspaceDeleteCommand,
    WorkspaceExportCommand, WorkspaceImportCommand, WorkspaceListCommand, WorkspacePurgeCommand,
    WorkspaceQueryCommand,
};
use symfony_console::application::Application;
use symfony_console::exception::Result;
use symfony_console::helper::helper_set::HelperSet;

/// The application of `bin/jackalope`, with the helpers that
/// `cli-config.php` makes in PHP.
///
/// The init command needs the [`DoctrineDbalHelper`]. All other commands
/// need the helper with the session,
/// [`PhpcrHelper`](php2rs_phpcr_phpcr_utils::console::helper::PhpcrHelper).
///
/// # Errors
///
/// The errors of `Application::add_command()`.
pub fn application(helper_set: Arc<HelperSet>) -> Result<Application> {
    let mut application = Application::new("Jackalope Command Line Interface", "0.1");
    application.set_catch_exceptions(true);
    application.set_helper_set(helper_set);
    for command in [
        NodeDumpCommand::command()?,
        NodeMoveCommand::command()?,
        NodeRemoveCommand::command()?,
        NodeTouchCommand::command()?,
        NodeTypeListCommand::command()?,
        NodeTypeRegisterCommand::command()?,
        WorkspaceCreateCommand::command()?,
        WorkspaceDeleteCommand::command()?,
        WorkspaceExportCommand::command()?,
        WorkspaceImportCommand::command()?,
        WorkspaceListCommand::command()?,
        WorkspacePurgeCommand::command()?,
        WorkspaceQueryCommand::command()?,
        InitDoctrineDbalCommand::command()?,
    ] {
        application.add_command(command)?;
    }
    Ok(application)
}
