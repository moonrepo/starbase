// Temporary: compares `PATH` lookups on the CI runners. Not meant to be merged.

use starbase_sandbox::create_empty_sandbox;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

const COMMANDS: usize = 200;
const ROUNDS: usize = 15;
const SPAWNS: usize = 120;

// Written to stderr directly, as the test harness captures `println!`
macro_rules! report {
    ($($arg:tt)*) => {
        writeln!(io::stderr(), "BENCH {}", format!($($arg)*)).unwrap()
    };
}

// The same check that the standard library does for each directory
#[cfg(windows)]
fn exists(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileAttributesW(name: *const u16) -> u32;
    }

    let path = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();

    unsafe { GetFileAttributesW(path.as_ptr()) != u32::MAX }
}

#[cfg(not(windows))]
fn exists(path: &Path) -> bool {
    path.metadata().is_ok_and(|meta| meta.is_file())
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn join(dirs: impl IntoIterator<Item = PathBuf>) -> OsString {
    env::join_paths(dirs).unwrap()
}

#[test]
fn bench() {
    let sandbox = create_empty_sandbox();
    let root = sandbox.path();
    let name = format!("tool{}", env::consts::EXE_SUFFIX);
    let last = root.join("last");
    let tool = last.join(&name);

    fs::create_dir_all(&last).unwrap();

    if cfg!(windows) {
        let system = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32");
        fs::copy(system.join("hostname.exe"), &tool).unwrap();
    } else {
        fs::write(&tool, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let shared = (0..48)
        .map(|i| root.join(format!("shared{i}")))
        .collect::<Vec<_>>();

    for dir in &shared {
        fs::create_dir_all(dir).unwrap();
    }

    report!("{} {}", env::consts::OS, env::consts::ARCH);

    // 1. The lookup itself, for commands that each have 2 directories of
    // their own, with and without skipping files known to be missing
    for shared_count in [18, 48] {
        let paths = (0..COMMANDS)
            .map(|i| {
                let own = [
                    root.join(format!("p{i}/node_modules/.bin")),
                    root.join(format!("p{i}/bin")),
                ];
                join(
                    own.into_iter()
                        .chain(shared[..shared_count].iter().cloned())
                        .chain([last.clone()]),
                )
            })
            .collect::<Vec<_>>();
        let (mut uncached, mut cached) = (vec![], vec![]);

        for _ in 0..ROUNDS {
            let now = Instant::now();
            for path in &paths {
                let found = env::split_paths(path)
                    .map(|dir| dir.join(&name))
                    .find(|file| exists(file));
                assert_eq!(found.as_ref(), Some(&tool));
            }
            uncached.push(now.elapsed() / COMMANDS as u32);

            let missing = scc::HashSet::<PathBuf>::new();
            let now = Instant::now();
            for path in &paths {
                let found = env::split_paths(path)
                    .map(|dir| dir.join(&name))
                    .find(|file| {
                        if missing.contains_sync(file) {
                            return false;
                        }
                        let found = exists(file);
                        if !found {
                            let _ = missing.insert_sync(file.clone());
                        }
                        found
                    });
                assert_eq!(found.as_ref(), Some(&tool));
            }
            cached.push(now.elapsed() / COMMANDS as u32);
        }

        report!(
            "lookup, {} dirs: uncached {:?}, cached {:?} per command",
            shared_count + 3,
            median(uncached),
            median(cached)
        );
    }

    // 2. What the standard library's own lookup costs. On Windows, a missing
    // program fails before a process is created, so only the lookup is timed.
    for count in [0, 20, 48] {
        let path = join(shared[..count].iter().cloned().chain([last.clone()]));
        let times = (0..COMMANDS)
            .map(|_| {
                let mut command = Command::new("starbase-missing-binary");
                command.env("PATH", &path);
                let now = Instant::now();
                assert!(command.spawn().is_err());
                now.elapsed()
            })
            .collect();

        report!(
            "std, missing program, {} dirs: {:?}",
            count + 1,
            median(times)
        );
    }

    // 3. Whole spawns by name and by absolute path, taking turns
    for count in [20, 48] {
        let path = join(shared[..count].iter().cloned().chain([last.clone()]));
        let run = |program: &Path| {
            let mut command = Command::new(program);
            command.env("PATH", &path).stdout(Stdio::null());
            let now = Instant::now();
            assert!(command.status().unwrap().success());
            now.elapsed()
        };
        let (mut by_name, mut by_path) = (vec![], vec![]);

        for _ in 0..SPAWNS {
            by_name.push(run(Path::new("tool")));
            by_path.push(run(&tool));
        }

        report!(
            "spawn, {} dirs: by name {:?}, by absolute path {:?}",
            count + 1,
            median(by_name),
            median(by_path)
        );
    }

    // 4. A miss through this machine's real `PATH`
    let path = env::var_os("PATH").unwrap();
    let count = env::split_paths(&path).count();
    let times = (0..COMMANDS)
        .map(|_| {
            let now = Instant::now();
            let found = env::split_paths(&path)
                .map(|dir| dir.join("starbase-missing-binary.exe"))
                .any(|file| exists(&file));
            assert!(!found);
            now.elapsed()
        })
        .collect();

    report!("real PATH, {count} dirs, all missing: {:?}", median(times));
}
