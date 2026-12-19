use crate::shell::os::is_executable;
use crate::{shell_error::ShellError, shells::*};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{LazyLock, RwLock};
use std::{env, fmt};
use tracing::{debug, instrument};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellType {
    Ash,
    Bash,
    Dash,
    Elvish,
    Fish,
    Ion,
    Murex,
    Nu,
    PowerShell,
    Pwsh,
    Sh,
    Xonsh,
    Zsh,
}

impl ShellType {
    /// Return a list of all shell types.
    pub fn variants() -> Vec<Self> {
        vec![
            Self::Ash,
            Self::Bash,
            Self::Dash,
            Self::Elvish,
            Self::Fish,
            Self::Ion,
            Self::Murex,
            Self::Nu,
            Self::PowerShell,
            Self::Pwsh,
            Self::Sh,
            Self::Xonsh,
            Self::Zsh,
        ]
    }

    /// Return a list of shell types for the current operating system.
    pub fn os_variants() -> Vec<Self> {
        #[cfg(windows)]
        {
            vec![
                Self::Bash,
                Self::Elvish,
                Self::Fish,
                Self::Murex,
                Self::Nu,
                Self::Xonsh,
                Self::PowerShell,
                Self::Pwsh,
            ]
        }

        #[cfg(unix)]
        Self::variants()
    }

    /// Detect the current shell by inspecting the `$SHELL` environment variable,
    /// and the parent process hierarchy.
    pub fn detect() -> Option<Self> {
        Self::try_detect().ok()
    }

    /// Detect the current shell by inspecting the `$SHELL` environment variable,
    /// and the parent process hierarchy. If no shell could be find, return a fallback.
    pub fn detect_with_fallback() -> Self {
        Self::detect().unwrap_or_default()
    }

    /// Detect the current shell by inspecting the `$SHELL` environment variable,
    /// and the parent process hierarchy, and return an error if not detected.
    #[instrument]
    pub fn try_detect() -> Result<Self, ShellError> {
        debug!("Attempting to detect the current shell");

        if let Ok(env_value) = env::var("SHELL")
            && !env_value.is_empty()
        {
            debug!(
                env = &env_value,
                "Detecting from SHELL environment variable"
            );

            if let Some(shell) = parse_shell_from_file_path(&env_value) {
                debug!("Detected {} shell", shell);

                return Ok(shell);
            }
        }

        debug!("Detecting from operating system");

        if let Some(shell) = os::detect() {
            debug!("Detected {} shell", shell);

            return Ok(shell);
        }

        debug!("Could not detect a shell!");

        Err(ShellError::CouldNotDetectShell)
    }

    /// Build a [`Shell`] instance from the current type.
    pub fn build(&self) -> BoxedShell {
        match self {
            Self::Ash => Box::new(Ash::new()),
            Self::Bash => Box::new(Bash::new()),
            Self::Dash => Box::new(Dash::new()),
            Self::Elvish => Box::new(Elvish::new()),
            Self::Fish => Box::new(Fish::new()),
            Self::Ion => Box::new(Ion::new()),
            Self::Murex => Box::new(Murex::new()),
            Self::Nu => Box::new(Nu::new()),
            Self::PowerShell => Box::new(PowerShell::new()),
            Self::Pwsh => Box::new(Pwsh::new()),
            Self::Sh => Box::new(Sh::new()),
            Self::Xonsh => Box::new(Xonsh::new()),
            Self::Zsh => Box::new(Zsh::new()),
        }
    }
}

impl Default for ShellType {
    fn default() -> Self {
        let fallback = os::detect_fallback();

        debug!("Defaulting to {} shell", fallback);

        fallback
    }
}

impl fmt::Display for ShellType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Ash => "ash",
                Self::Bash => "bash",
                Self::Dash => "dash",
                Self::Elvish => "elvish",
                Self::Fish => "fish",
                Self::Ion => "ion",
                Self::Murex => "murex",
                Self::Nu => "nu",
                Self::PowerShell => "powershell",
                Self::Pwsh => "pwsh",
                Self::Sh => "sh",
                Self::Xonsh => "xonsh",
                Self::Zsh => "zsh",
            }
        )
    }
}

impl FromStr for ShellType {
    type Err = ShellError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ash" => Ok(ShellType::Ash),
            "bash" => Ok(ShellType::Bash),
            "dash" => Ok(ShellType::Dash),
            "elv" | "elvish" => Ok(ShellType::Elvish),
            "fish" => Ok(ShellType::Fish),
            "ion" => Ok(ShellType::Ion),
            "murex" => Ok(ShellType::Murex),
            "nu" | "nushell" => Ok(ShellType::Nu),
            "powershell" | "powershell_ise" => Ok(ShellType::PowerShell),
            "pwsh" => Ok(ShellType::Pwsh),
            "sh" => Ok(ShellType::Sh),
            "xonsh" | "xon.sh" => Ok(ShellType::Xonsh),
            "zsh" => Ok(ShellType::Zsh),
            _ => Err(ShellError::UnknownShell {
                name: value.to_owned(),
            }),
        }
    }
}

impl TryFrom<&str> for ShellType {
    type Error = ShellError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::from_str(value)
    }
}

impl TryFrom<String> for ShellType {
    type Error = ShellError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::from_str(&value)
    }
}

pub fn parse_shell_from_file_path<P: AsRef<Path>>(path: P) -> Option<ShellType> {
    // Remove trailing extensions (like `.exe`)
    let name = path.as_ref().file_stem()?.to_str()?;

    // Remove login shell leading `-`
    ShellType::from_str(name.strip_prefix('-').unwrap_or(name)).ok()
}

// Every wrapped command resolves its shell, and searching checks each directory
// on `PATH`, so remember where a shell was last found, keyed by its name and path
static RESOLVED_SHELLS: LazyLock<RwLock<HashMap<(String, OsString), PathBuf>>> =
    LazyLock::new(Default::default);

fn is_within_node_modules(dir: &Path) -> bool {
    dir.components()
        .any(|component| component.as_os_str() == "node_modules")
}

fn find_executable(name: &str, path: &OsStr) -> Option<PathBuf> {
    #[cfg(windows)]
    let file = if name.ends_with(".exe") {
        name.to_owned()
    } else {
        format!("{name}.exe")
    };

    #[cfg(unix)]
    let file = name.to_owned();

    if let Ok(shells) = RESOLVED_SHELLS.read()
        && let Some(exe_path) = shells.get(&(file.clone(), path.to_owned()))
    {
        return Some(exe_path.to_owned());
    }

    for dir in env::split_paths(path) {
        if !dir.is_absolute() || is_within_node_modules(&dir) {
            continue;
        }

        let exe_path = dir.join(&file);

        if exe_path.is_file() && is_executable(&exe_path) {
            if let Ok(mut shells) = RESOLVED_SHELLS.write() {
                shells.insert((file, path.to_owned()), exe_path.clone());
            }

            return Some(exe_path);
        }
    }

    None
}

/// Find the absolute path of an executable (without an extension) within
/// the provided `PATH` value. Relative directories are skipped, as they
/// resolve differently depending on the working directory.
pub fn find_shell_in_path<T: AsRef<str>>(name: T, path: &OsStr) -> Option<PathBuf> {
    find_executable(name.as_ref(), path)
}

/// Find the absolute path of an executable within the system `PATH`.
pub fn find_shell_on_path<T: AsRef<str>>(name: T) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    find_executable(name.as_ref(), &path)
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::io::BufRead;
    use std::process::{self, Command};
    use tracing::trace;

    pub struct ProcessStatus {
        ppid: Option<u32>,
        comm: String,
    }

    // PPID COMM
    //  635 -zsh
    pub fn detect_from_process_status(current_pid: u32) -> Option<ProcessStatus> {
        let output = Command::new("ps")
            .args(["-o", "ppid,comm"])
            .arg(current_pid.to_string())
            .output()
            .ok()?;

        let mut lines = output.stdout.lines();
        let line = lines.nth(1)?.ok()?;
        let mut parts = line.split_whitespace();

        match (parts.next(), parts.next()) {
            (Some(ppid), Some(comm)) => {
                let status = ProcessStatus {
                    ppid: ppid.parse().ok(),
                    comm: comm.to_owned(),
                };

                trace!(
                    pid = current_pid,
                    next_pid = &status.ppid,
                    comm = &status.comm,
                    "Running ps command to find shell"
                );

                Some(status)
            }
            _ => None,
        }
    }

    pub fn detect() -> Option<ShellType> {
        let mut pid = Some(process::id());
        let mut depth = 0;

        while let Some(current_pid) = pid {
            if depth > 10 || pid.is_some_and(|id| id == 0) {
                return None;
            }

            let Some(status) = detect_from_process_status(current_pid) else {
                break;
            };

            if let Some(shell) = parse_shell_from_file_path(status.comm) {
                return Some(shell);
            }

            pid = status.ppid;
            depth += 1;
        }

        None
    }

    pub fn detect_fallback() -> ShellType {
        if find_shell_on_path(ShellType::Bash.to_string()).is_some() {
            ShellType::Bash
        } else {
            ShellType::Sh
        }
    }

    pub fn is_executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;

        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use sysinfo::{ProcessesToUpdate, System, get_current_pid};
    use tracing::trace;

    pub fn detect() -> Option<ShellType> {
        let mut system = System::new().ok()?;
        let mut pid = get_current_pid().ok();
        let mut depth = 0;

        while let Some(current_pid) = pid {
            if depth > 10 {
                return None;
            }

            system.refresh_processes(ProcessesToUpdate::Some(&[current_pid]), true);

            if let Some(process) = system.process(current_pid) {
                pid = process.parent();

                if let Some(exe_path) = process.exe() {
                    trace!(
                        pid = current_pid.as_u32(),
                        next_pid = pid.map(|p| p.as_u32()),
                        exe = ?exe_path,
                        "Inspecting process to find shell"
                    );

                    if let Some(shell) = parse_shell_from_file_path(exe_path) {
                        return Some(shell);
                    }
                }
            } else {
                break;
            }

            depth += 1;
        }

        None
    }

    pub fn detect_fallback() -> ShellType {
        if find_shell_on_path(ShellType::Pwsh.to_string()).is_some() {
            ShellType::Pwsh
        } else {
            ShellType::PowerShell
        }
    }

    pub fn is_executable(_path: &Path) -> bool {
        true
    }
}
