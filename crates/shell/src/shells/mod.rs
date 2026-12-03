mod ash;
mod bash;
mod dash;
mod elvish;
mod fish;
mod ion;
mod murex;
mod nu;
mod powershell;
mod pwsh;
mod sh;
mod xonsh;
mod zsh;

pub use ash::*;
pub use bash::*;
pub use dash::*;
pub use elvish::*;
pub use fish::*;
pub use ion::*;
pub use murex::*;
pub use nu::*;
pub use powershell::*;
pub use pwsh::*;
pub use sh::*;
pub use xonsh::*;
pub use zsh::*;

use crate::helpers::get_env_var_regex;
use crate::hooks::*;
use crate::quoter::*;
use crate::shell::find_shell_in_path;
use crate::shell_error::ShellError;
use shell_quote::Quotable;
use std::env;
use std::ffi::OsString;
use std::fmt::{Debug, Display};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolve the program of a shell to an absolute path, using the current process's
/// `PATH`. When a command's own `PATH` is modified, a bare program name is resolved
/// through that `PATH` instead, where a binary of the same name, like a `bash` in
/// `node_modules/.bin`, would replace the shell. Directories within `node_modules`
/// are skipped, see [`find_shell_in_path`]. Falls back to the name when the shell
/// can't be found.
pub fn resolve_shell_program(name: &str) -> OsString {
    env::var_os("PATH")
        .and_then(|path| find_shell_in_path(name, &path))
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from(name))
}

pub trait Shell: Debug + Display + Send + Sync {
    /// Create a quoter for the provided string.
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a>;

    /// Create a command that wraps the provided command line in the current shell.
    fn create_wrapped_command(&self, line: &str) -> Command {
        self.create_wrapped_command_with(OsString::from(line))
    }

    /// Create a command that wraps the provided value in the current shell.
    /// The shell is resolved with [`resolve_shell_program`].
    fn create_wrapped_command_with(&self, line: OsString) -> Command {
        let mut command = Command::new(resolve_shell_program(&self.to_string()));
        // This is pretty much the same for all shells except pwsh.
        // bash -c "command", nu -c "command", etc...
        command.arg("-c");
        command.arg(line);
        command
    }

    /// Format the provided statement.
    fn format(&self, statement: Statement<'_>) -> String;

    /// Format an alias by either setting or unsetting the value.
    fn format_alias(&self, name: &str, value: Option<&str>) -> String {
        match value {
            Some(value) => self.format_alias_set(name, value),
            None => self.format_alias_unset(name),
        }
    }

    /// Format an alias that will be set to the entire shell.
    fn format_alias_set(&self, name: &str, value: &str) -> String {
        self.format(Statement::SetAlias {
            name,
            value,
            hook: false,
        })
    }

    /// Format an alias that will be unset from the entire shell.
    fn format_alias_unset(&self, name: &str) -> String {
        self.format(Statement::UnsetAlias { name, hook: false })
    }

    /// Format a function by either defining or removing it.
    fn format_function(&self, name: &str, body: Option<&str>) -> String {
        match body {
            Some(body) => self.format_function_set(name, body),
            None => self.format_function_unset(name),
        }
    }

    /// Format a function that will be defined for the entire shell.
    fn format_function_set(&self, name: &str, body: &str) -> String {
        self.format(Statement::SetFunction {
            name,
            body,
            hook: false,
        })
    }

    /// Format a function that will be removed from the entire shell.
    fn format_function_unset(&self, name: &str) -> String {
        self.format(Statement::UnsetFunction { name, hook: false })
    }

    /// Format an environment variable by either setting or unsetting the value.
    fn format_env(&self, key: &str, value: Option<&str>) -> String {
        match value {
            Some(value) => self.format_env_set(key, value),
            None => self.format_env_unset(key),
        }
    }

    /// Format an environment variable that will be set to the entire shell.
    fn format_env_set(&self, key: &str, value: &str) -> String {
        self.format(Statement::SetEnv {
            key,
            value,
            hook: false,
        })
    }

    /// Format an environment variable that will be set to the entire shell, where
    /// the value is taken literally: it's quoted so that the shell expands nothing
    /// within it (variables, commands, globs, `~`, escapes, etc).
    ///
    /// Unlike [`Shell::format_env_set`], the key is written as-is, so it must be a
    /// valid environment variable name: ASCII letters, digits, and underscores,
    /// not starting with a digit.
    fn format_env_set_literal(&self, key: &str, value: &str) -> String {
        format!(
            "export {key}={};",
            self.create_quoter(Quotable::from(value)).quote()
        )
    }

    /// Format an environment variable that will be unset from the entire shell.
    fn format_env_unset(&self, key: &str) -> String {
        self.format(Statement::UnsetEnv { key, hook: false })
    }

    /// Format the provided paths to prepend the `PATH` environment variable.
    fn format_path_prepend(&self, paths: &[String]) -> String {
        self.format(Statement::ModifyPath {
            paths,
            key: Some("PATH"),
            orig_key: Some("PATH"),
            hook: false,
        })
    }

    /// Format the provided paths to override the `PATH` environment variable.
    fn format_path_set(&self, paths: &[String]) -> String {
        self.format(Statement::ModifyPath {
            paths,
            key: Some("PATH"),
            orig_key: None,
            hook: false,
        })
    }

    /// Format the provided paths to override the `PATH` environment variable,
    /// where each path is taken literally, like [`Shell::format_env_set_literal`].
    fn format_path_set_literal(&self, paths: &[String]) -> String {
        self.format_env_set_literal("PATH", &paths.join(":"))
    }

    /// Format a hook for the current shell.
    fn format_hook(&self, hook: Hook) -> Result<String, ShellError> {
        Err(ShellError::NoHookSupport {
            name: self.to_string(),
            info: hook.get_info().to_owned(),
        })
    }

    /// Return the path in which commands, aliases, and other settings will be configured.
    fn get_config_path(&self, home_dir: &Path) -> PathBuf;

    /// Return the path in which environment settings will be defined.
    fn get_env_path(&self, home_dir: &Path) -> PathBuf;

    /// Return a regex pattern for matching against environment variables.
    fn get_env_regex(&self) -> regex::Regex {
        get_env_var_regex().to_owned()
    }

    /// Return a list of all possible profile/rc/config paths.
    /// Ordered from most to least common/applicable.
    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf>;

    /// Quote the provided string.
    fn quote(&self, value: &str) -> String {
        self.quote_with(Quotable::from(value))
    }

    /// Quote the provided value.
    fn quote_with(&self, value: Quotable<'_>) -> String {
        self.create_quoter(value).maybe_quote()
    }
}

pub type BoxedShell = Box<dyn Shell>;
