use crate::cache::Cache;
use crate::command::Command;
use crate::env::Env;
use crate::exe::Executable;
use crate::helpers::format_command_line;
use crate::output::Output;
use crate::process_error::ProcessError;
use crate::process_set::ProcessSet;
use crate::shared_child::SharedChild;
use miette::IntoDiagnostic;
use rustc_hash::FxHashMap;
use starbase_console::Reporter;
use starbase_shell::join_exe_args;
use starbase_styles::color;
use std::env;
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf, absolute, is_separator};
use std::process::Command as StdCommand;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command as TokioCommand;
use tracing::{debug, enabled};

impl<R: Reporter> Command<R> {
    /// Build the equivalent [`std::process::Command`], with the shell
    /// wrapping, environment, working directory, and lookup paths applied.
    pub fn create_sync_command(&self) -> miette::Result<StdCommand> {
        let lookup_path = self.create_lookup_path()?;

        // When the command is wrapped in a shell, we need to create a single
        // string of the full command line with args quoted correctly, as
        // it's passed as a single argument to the shell: `bash -c "command line"`
        let mut command = if self.shell.is_some() || self.exe.requires_shell() {
            let shell_type = self.shell.unwrap_or_default();
            let shell = shell_type.build();

            let script = match &self.exe {
                Executable::Binary(bin) => join_exe_args(&shell, bin, &self.args, false),
                Executable::Script(script) => script.to_owned(),
            };

            let mut command = shell.create_wrapped_command_with(script);

            // Non-interactive bash sources the file referenced by `BASH_ENV`
            // on startup, after the process environment has been applied.
            // CI providers like CircleCI persist environment variables between
            // steps through this file, so an `export PATH=...` within it will
            // overwrite the `PATH` we explicitly set for this process.
            // https://github.com/moonrepo/moon/issues/1998
            if matches!(shell_type, starbase_shell::ShellType::Bash)
                && !self.env.contains_key(OsStr::new("BASH_ENV"))
            {
                command.env_remove("BASH_ENV");
            }

            command
        }
        // When the command is not in a shell, we can create a standard command
        // and pass the non-quoted args separately
        else {
            let mut command = self.create_program_command(lookup_path.as_deref());

            for arg in &self.args {
                command.arg(&arg.value);
            }

            command
        };

        // Then set explicit vars
        for (key, value) in &self.env {
            match value {
                Env::Set(value) => {
                    command.env(key, value);
                }
                Env::SetIfMissing(value) => {
                    if env::var_os(key).is_none() {
                        command.env(key, value);
                    }
                }
                Env::Unset => {
                    command.env_remove(key);
                }
            };
        }

        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
            command.env("PWD", cwd);
        }

        // And lastly inherit lookup paths
        if let Some(path) = lookup_path {
            command.env("PATH", path);
        }

        Ok(command)
    }

    // The `PATH` to set for the child, with the lookup paths prepended to
    // this process's own, unless the command sets `PATH` explicitly
    fn create_lookup_path(&self) -> miette::Result<Option<OsString>> {
        if self.paths.is_empty() || self.env.contains_key(OsStr::new("PATH")) {
            return Ok(None);
        }

        let mut paths = self.paths.iter().map(PathBuf::from).collect::<Vec<_>>();

        if let Some(path_value) = env::var_os("PATH") {
            paths.extend(env::split_paths(&path_value));
        }

        env::join_paths(paths).map(Some).into_diagnostic()
    }

    // Create a command that runs the binary directly, without a shell. The
    // binary is resolved to the file that the standard library would run, so
    // that the lookup is cached.
    //
    // On Unix, this also lets it spawn with `posix_spawn`. Otherwise it
    // falls back to `fork` + `exec` when the child's `PATH` differs from
    // this process's own, and a forked child of a multi-threaded process
    // can crash before it executes the binary on macOS.
    // https://github.com/moonrepo/moon/issues/2834
    fn create_program_command(&self, lookup_path: Option<&OsStr>) -> StdCommand {
        let program = self.exe.as_os_str();

        // The `PATH` the child receives, when it's not this process's own
        let child_path = match self.env.get(OsStr::new("PATH")) {
            Some(Env::Set(value)) => Some(value.as_os_str()),
            Some(Env::SetIfMissing(value)) if env::var_os("PATH").is_none() => {
                Some(value.as_os_str())
            }
            Some(_) => None,
            None => lookup_path,
        };

        match resolve_program(program, child_path, self.cwd.as_deref()) {
            Some(resolved) => {
                #[cfg_attr(windows, allow(unused_mut))]
                let mut command = StdCommand::new(resolved);

                // Keep the name the program was given, like `execvp` does.
                // Windows has no way to, so the child sees the full path.
                #[cfg(unix)]
                std::os::unix::process::CommandExt::arg0(&mut command, program);

                command
            }
            None => StdCommand::new(program),
        }
    }

    /// Build the equivalent [`tokio::process::Command`]. See
    /// [`Self::create_sync_command`] for details.
    pub fn create_async_command(&self) -> miette::Result<TokioCommand> {
        Ok(TokioCommand::from(self.create_sync_command()?))
    }

    // Spawn into `set`, in a process group or job object of its own when
    // `contain` is set
    pub(crate) fn spawn_child(
        &self,
        set: &ProcessSet,
        command: TokioCommand,
        contain: bool,
    ) -> io::Result<SharedChild> {
        if contain {
            set.spawn_contained(command)
        } else {
            set.spawn(command)
        }
    }

    // Fail with a timeout error if `with_timeout` gave up on the exec
    pub(crate) fn check_timeout(
        &self,
        result: Option<miette::Result<Output>>,
    ) -> miette::Result<Output> {
        result.unwrap_or_else(|| {
            Err(ProcessError::Timeout {
                bin: self.get_bin_name(),
                timeout: self.timeout.unwrap_or_default(),
            }
            .into())
        })
    }

    pub(crate) fn handle_nonzero_status(
        &mut self,
        output: &Output,
        with_message: bool,
    ) -> miette::Result<()> {
        if self.should_error_nonzero() && !output.success() {
            return Err(output.to_error(self.get_bin_name(), with_message).into());
        }

        Ok(())
    }

    pub(crate) fn handle_cached_output(&mut self, output: Output) -> miette::Result<Output> {
        self.handle_nonzero_status(&output, true)?;

        Ok(output)
    }

    pub(crate) fn pre_log_command(&self, child: &SharedChild) {
        let console = self
            .console
            .as_ref()
            .filter(|console| self.print_command && !console.out.is_quiet());
        let should_log = enabled!(tracing::Level::DEBUG);

        // Avoid all this overhead if we're not printing or logging
        if console.is_none() && !should_log {
            return;
        }

        let root_dir = match &self.debug.root_dir_env_key {
            Some(base_key) => {
                let key = OsString::from(base_key);

                match self.env.get(&key).and_then(|var| var.get_value()) {
                    Some(value) => value.to_os_string(),
                    None => env::var_os(&key).unwrap_or_default(),
                }
            }
            None => OsString::new(),
        };

        // Determine root dir and working dir
        let root_dir = if root_dir.is_empty() {
            env::current_dir().unwrap_or_default()
        } else {
            PathBuf::from(root_dir)
        };

        let working_dir = PathBuf::from(self.cwd.as_deref().unwrap_or(root_dir.as_os_str()));

        // Print the command line to the console
        if let Some(console) = console {
            let command_line = self.get_command_line(false, false);

            let _ =
                console
                    .out
                    .write_line(format_command_line(&command_line, &root_dir, &working_dir));
        }

        if !should_log {
            return;
        }

        let env_vars: FxHashMap<&OsString, &OsString> = self
            .env
            .iter()
            .filter_map(|(key, value)| {
                if value == &Env::Unset {
                    None
                } else if self.debug.print_env
                    || key.to_str().is_some_and(|k| {
                        self.debug
                            .env_key_prefixes
                            .iter()
                            .any(|prefix| k.starts_with(prefix))
                    })
                {
                    Some((key, value.get_value().unwrap()))
                } else {
                    None
                }
            })
            .collect();

        let shell = self.shell.as_ref().map(|sh| sh.to_string());
        let input_size = (!self.input.is_empty()).then(|| self.get_input_size());
        let command_line = self.get_command_line(true, true);

        debug!(
            pid = child.id(),
            shell,
            env = ?env_vars,
            cwd = ?working_dir,
            input_size,
            "Running command {}",
            color::shell(command_line)
        );
    }

    pub(crate) fn post_log_command(&self, child: &SharedChild, instant: Instant) {
        debug!(pid = child.id(), "Ran command in {:?}", instant.elapsed());
    }

    pub(crate) async fn write_input_to_stdin(&self, child: &SharedChild) -> miette::Result<()> {
        if !self.should_pass_stdin() {
            return Ok(());
        }

        let Some(mut stdin) = child.take_stdin().await else {
            return Ok(());
        };

        let input = self.input.join(OsStr::new(" "));

        let write_result = tokio::select! {
            biased;
            _ = child.wait_till_output_stopped() => return Ok(()),
            result = stdin.write_all(input.as_encoded_bytes()) => result,
        };

        if let Err(error) = write_result {
            // The child exited, or closed its stdin, before consuming all
            // input. Not a failure in itself: the child's exit status is
            // the outcome.
            if error.kind() != io::ErrorKind::BrokenPipe {
                return Err(ProcessError::WriteInput {
                    bin: self.get_bin_name(),
                    error: Box::new(error),
                }
                .into());
            }

            debug!(
                bin = self.get_bin_name(),
                "Child process closed stdin before all input was written"
            );
        }

        drop(stdin);

        Ok(())
    }
}

// Run an exec, giving up once `timeout` passes. Dropping the exec drops the
// child's owner, which kills the child, along with its tree when contained.
pub(crate) async fn with_timeout<F: Future>(
    timeout: Option<Duration>,
    exec: F,
) -> Option<F::Output> {
    match timeout {
        Some(timeout) => tokio::time::timeout(timeout, exec).await.ok(),
        None => Some(exec.await),
    }
}

// Whether a `PATH` lookup would stop at this file
#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    file.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

// The standard library accepts anything that exists, without following links
#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.symlink_metadata().is_ok()
}

// Resolve a program to the absolute path of the file that the standard
// library would run in the child (through `execvp` on Unix), or `None` to
// leave it as is. That's when the program is already absolute, when the
// child inherits this process's `PATH` (which is searched when spawning), or
// when it can't be found, so that spawning fails with the same error as
// before. On Windows, the standard library then also searches the system
// directories.
fn resolve_program(
    program: &OsStr,
    child_path: Option<&OsStr>,
    cwd: Option<&OsStr>,
) -> Option<PathBuf> {
    if Path::new(program).is_absolute() {
        return None;
    }

    // Relative paths, of the program or of a `PATH` entry, are relative to
    // the child's working directory, as it changes directory before `exec`.
    // On Windows, they're relative to this process's own.
    let to_absolute = |path: &Path| match cwd {
        Some(cwd) if cfg!(unix) => absolute(Path::new(cwd).join(path)).ok(),
        _ => absolute(path).ok(),
    };

    // A program with a separator, like `./bin/tool`, isn't looked up through
    // `PATH`. It only needs resolving with a working directory, as macOS
    // can't spawn it relative to one.
    if program
        .as_encoded_bytes()
        .iter()
        .any(|byte| is_separator(*byte as char))
    {
        return cwd
            .filter(|_| cfg!(unix))
            .and_then(|_| to_absolute(Path::new(program)));
    }

    // A bare program, like `node`, is looked up through `PATH`, in order.
    // An empty entry is the working directory on Unix, and skipped on
    // Windows, which also looks for an `.exe` when there's no extension.
    let child_path = child_path?;
    let cache = Cache::instance();
    let mut name = program.to_os_string();

    if cfg!(windows) && !name.as_encoded_bytes().contains(&b'.') {
        name.push(".exe");
    }

    let find = |use_cache: bool| {
        env::split_paths(child_path)
            .filter(|dir| cfg!(unix) || !dir.as_os_str().is_empty())
            .filter_map(|dir| to_absolute(&dir.join(&name)))
            .find(|file| {
                if use_cache && cache.is_missing_exe(file) {
                    return false;
                }

                let found = is_program(file);

                if !found {
                    cache.set_missing_exe(file.clone());
                }

                found
            })
    };

    // When it's not found, check every directory again, as it may have been
    // installed since
    let file = find(true).or_else(|| find(false))?;

    tracing::trace!(
        exe = ?program,
        resolved = ?file,
        "Resolved executable to an absolute path",
    );

    Some(file)
}
