use crate::output::Output;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

static INSTANCE: LazyLock<Cache> = LazyLock::new(|| Cache {
    #[cfg(unix)]
    missing_exes: Arc::new(scc::HashSet::new()),
    output: Arc::new(scc::HashCache::new()),
});

/// The exe lookups and output of prior runs, shared by the whole process.
pub(crate) struct Cache {
    /// Files that a `PATH` lookup found no exe at, like `/usr/bin/node`.
    /// The exe's name is included, so a directory that's missing one exe is
    /// still checked for others.
    #[cfg(unix)]
    pub missing_exes: Arc<scc::HashSet<PathBuf>>,

    /// Keyed by [`Command::get_cache_key`](crate::Command::get_cache_key).
    pub output: Arc<scc::HashCache<String, Output>>,
}

impl Cache {
    pub fn instance() -> &'static Cache {
        &INSTANCE
    }

    #[cfg(unix)]
    pub fn is_missing_exe(&self, file: &Path) -> bool {
        self.missing_exes.contains_sync(file)
    }

    #[cfg(unix)]
    pub fn set_missing_exe(&self, file: PathBuf) {
        let _ = self.missing_exes.insert_sync(file);
    }

    pub async fn get_output(&self, key: &str) -> Option<Output> {
        self.output
            .read_async(key, |_, output| output.clone())
            .await
    }

    pub async fn set_output(&self, key: String, output: Output) {
        // Another identical command may have completed while this one ran.
        // Keeping the first result is sufficient because both have the same
        // cache identity.
        let _ = self.output.put_async(key, output).await;
    }
}
