use crate::fs;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fmt::Debug;
use std::fs::FileType;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Instant;
use tracing::{instrument, trace};
use wax::{
    Any, Program,
    query::{Boundedness, Variance},
    walk::{Entry, FileIterator, LinkBehavior},
};

#[cfg(feature = "glob-cache")]
pub use crate::glob_cache::GlobCache;
pub use crate::glob_error::GlobError;
pub use wax::{self, Glob, escape};

static GLOBAL_NEGATIONS: LazyLock<RwLock<Vec<&'static str>>> =
    LazyLock::new(|| RwLock::new(vec!["**/.{git,svn}/**", "**/.DS_Store", "node_modules/**"]));

const PARENT_TRAVERSAL: &str = "...";

/// Add global negated patterns to all glob sets and walking operations.
pub fn add_global_negations<I>(patterns: I)
where
    I: IntoIterator<Item = &'static str>,
{
    let mut negations = GLOBAL_NEGATIONS.write().unwrap();
    negations.extend(patterns);
    drop(negations);

    reset_cache();
}

/// Set global negated patterns to be used by all glob sets and walking operations.
/// This will overwrite any existing global negated patterns.
pub fn set_global_negations<I>(patterns: I)
where
    I: IntoIterator<Item = &'static str>,
{
    let mut negations = GLOBAL_NEGATIONS.write().unwrap();
    negations.clear();
    negations.extend(patterns);
    drop(negations);

    reset_cache();
}

// Cached sets and results include the previous global negations, so are now stale.
// The lock must be released first, as building a cached set reads the negations.
fn reset_cache() {
    #[cfg(feature = "glob-cache")]
    GlobCache::instance().reset();
}

/// Match values against a set of glob patterns.
pub struct GlobSet<'glob> {
    expressions: Any<'glob>,
    negations: Any<'glob>,
    enabled: bool,
}

impl GlobSet<'_> {
    /// Create a new glob set from the list of patterns.
    /// Negated patterns must start with `!`.
    pub fn new<'new, I, V>(patterns: I) -> Result<GlobSet<'new>, GlobError>
    where
        I: IntoIterator<Item = &'new V> + Debug,
        V: AsRef<str> + 'new + ?Sized,
    {
        let (expressions, negations) = split_patterns(patterns);

        GlobSet::new_split(expressions, negations)
    }

    /// Create a new owned/static glob set from the list of patterns.
    /// Negated patterns must start with `!`.
    pub fn new_owned<'new, I, V>(patterns: I) -> Result<GlobSet<'static>, GlobError>
    where
        I: IntoIterator<Item = &'new V> + Debug,
        V: AsRef<str> + 'new + ?Sized,
    {
        let (expressions, negations) = split_patterns(patterns);

        GlobSet::new_split_owned(expressions, negations)
    }

    /// Create a new owned/static glob set from the list of patterns, and cache it
    /// globally, so that subsequent calls with the same patterns reuse it.
    /// Negated patterns must start with `!`.
    #[cfg(feature = "glob-cache")]
    pub fn new_cached<'new, I, V>(patterns: I) -> Result<Arc<GlobSet<'static>>, GlobError>
    where
        I: IntoIterator<Item = &'new V> + Debug,
        V: AsRef<str> + 'new + ?Sized,
    {
        let (expressions, negations) = split_patterns(patterns);

        GlobSet::new_split_cached(expressions, negations)
    }

    /// Create a new glob set with explicitly separate expressions and negations.
    /// Negated patterns must not start with `!`.
    pub fn new_split<'new, I1, V1, I2, V2>(
        expressions: I1,
        negations: I2,
    ) -> Result<GlobSet<'new>, GlobError>
    where
        I1: IntoIterator<Item = &'new V1>,
        V1: AsRef<str> + 'new + ?Sized,
        I2: IntoIterator<Item = &'new V2>,
        V2: AsRef<str> + 'new + ?Sized,
    {
        let ex = expressions
            .into_iter()
            .map(|pattern| pattern.as_ref())
            .collect::<Vec<_>>();
        let mut ng = negations
            .into_iter()
            .map(|pattern| pattern.as_ref())
            .collect::<Vec<_>>();

        // Expanded patterns are owned, so can't be borrowed by the set
        if ex
            .iter()
            .chain(&ng)
            .any(|pattern| has_parent_traversal(pattern))
        {
            return GlobSet::new_split_owned(&ex, &ng);
        }

        ng.extend(GLOBAL_NEGATIONS.read().unwrap().iter());

        Ok(GlobSet {
            expressions: any_pattern(&ex, "<expressions>")?,
            negations: any_pattern(&ng, "<negations>")?,
            enabled: !ex.is_empty() || !ng.is_empty(),
        })
    }

    /// Create a new owned/static glob set with explicitly separate expressions and negations.
    /// Negated patterns must not start with `!`.
    pub fn new_split_owned<'new, I1, V1, I2, V2>(
        expressions: I1,
        negations: I2,
    ) -> Result<GlobSet<'static>, GlobError>
    where
        I1: IntoIterator<Item = &'new V1>,
        V1: AsRef<str> + 'new + ?Sized,
        I2: IntoIterator<Item = &'new V2>,
        V2: AsRef<str> + 'new + ?Sized,
    {
        let mut ex = vec![];
        let mut ng = vec![];
        let mut count = 0;

        for pattern in expressions.into_iter() {
            for pattern in expand_parent_traversal(pattern.as_ref())? {
                ex.push(create_glob(&pattern)?.into_owned());
                count += 1;
            }
        }

        for pattern in negations.into_iter() {
            for pattern in expand_parent_traversal(pattern.as_ref())? {
                ng.push(create_glob(&pattern)?.into_owned());
                count += 1;
            }
        }

        let global_negations = GLOBAL_NEGATIONS.read().unwrap();

        for pattern in global_negations.iter() {
            ng.push(create_glob(pattern)?.into_owned());
            count += 1;
        }

        Ok(GlobSet {
            expressions: any_glob(ex, "<expressions>")?,
            negations: any_glob(ng, "<negations>")?,
            enabled: count > 0,
        })
    }

    /// Create a new owned/static glob set with explicitly separate expressions and negations,
    /// and cache it globally, so that subsequent calls with the same patterns reuse it.
    /// Negated patterns must not start with `!`.
    #[cfg(feature = "glob-cache")]
    pub fn new_split_cached<'new, I1, V1, I2, V2>(
        expressions: I1,
        negations: I2,
    ) -> Result<Arc<GlobSet<'static>>, GlobError>
    where
        I1: IntoIterator<Item = &'new V1>,
        V1: AsRef<str> + 'new + ?Sized,
        I2: IntoIterator<Item = &'new V2>,
        V2: AsRef<str> + 'new + ?Sized,
    {
        let mut expressions = expressions
            .into_iter()
            .map(|pattern| pattern.as_ref())
            .collect::<Vec<_>>();
        let mut negations = negations
            .into_iter()
            .map(|pattern| pattern.as_ref())
            .collect::<Vec<_>>();

        // Order doesn't affect matching, so sort for a deterministic cache key
        expressions.sort();
        negations.sort();

        GlobCache::instance().cache_set(&expressions, &negations, |ex, ng| {
            GlobSet::new_split_owned(ex, ng)
        })
    }

    /// Return true if the path matches the negated patterns.
    pub fn is_excluded<P: AsRef<OsStr>>(&self, path: P) -> bool {
        self.negations.is_match(path.as_ref())
    }

    /// Return true if the path matches the non-negated patterns.
    pub fn is_included<P: AsRef<OsStr>>(&self, path: P) -> bool {
        self.expressions.is_match(path.as_ref())
    }

    /// Return true if the path matches the glob patterns,
    /// while taking into account negated patterns.
    pub fn matches<P: AsRef<OsStr>>(&self, path: P) -> bool {
        if !self.enabled {
            return false;
        }

        let path = path.as_ref();

        // Most paths don't match the expressions, so checking them
        // first avoids also checking the negations for those paths
        self.is_included(path) && !self.is_excluded(path)
    }
}

/// Parse and create a [`Glob`] instance from the borrowed string pattern.
/// If parsing fails, a [`GlobError`] is returned.
#[inline]
pub fn create_glob(pattern: &str) -> Result<Glob<'_>, GlobError> {
    Glob::new(pattern).map_err(|error| GlobError::Create {
        glob: pattern.to_owned(),
        error: Box::new(error),
    })
}

/// Combine a list of globs into a single [`Any`] matcher, returning a
/// [`GlobError`] instead of panicking if the combination is invalid.
#[inline]
pub fn any_glob<'a, I>(globs: I, desc: &str) -> Result<Any<'a>, GlobError>
where
    I: IntoIterator<Item = Glob<'a>>,
{
    wax::any(globs).map_err(|error| GlobError::Create {
        glob: desc.to_owned(),
        error: Box::new(error),
    })
}

// Unlike `any_glob`, borrowed patterns are only parsed, instead of also compiling
// each pattern on its own, which more than doubles the cost
fn any_pattern<'a>(patterns: &[&'a str], desc: &str) -> Result<Any<'a>, GlobError> {
    wax::any(patterns.iter().copied()).map_err(|error| {
        // The error doesn't include the pattern, so find it to report it
        patterns
            .iter()
            .find_map(|pattern| create_glob(pattern).err())
            .unwrap_or_else(|| GlobError::Create {
                glob: desc.to_owned(),
                error: Box::new(error),
            })
    })
}

/// Return true if the provided string looks like a glob pattern.
/// This is not exhaustive and may be inaccurate.
#[inline]
pub fn is_glob<T: AsRef<str> + Debug>(value: T) -> bool {
    let value = value.as_ref();

    if value.contains("**") || value.starts_with('!') || has_parent_traversal(value) {
        return true;
    }

    let is_escaped =
        |index: usize| index > 0 && value.as_bytes().get(index - 1).is_some_and(|b| *b == b'\\');

    for single in ['*', '?'] {
        if value
            .match_indices(single)
            .any(|(index, _)| !is_escaped(index))
        {
            return true;
        }
    }

    for (open, close) in [('{', '}'), ('[', ']')] {
        if value.contains(close)
            && value
                .match_indices(open)
                .any(|(index, _)| !is_escaped(index))
        {
            return true;
        }
    }

    false
}

/// Unescape meta characters that were escaped with [`escape`], like `\:` and
/// `\[`, so that a literal glob segment can be used as a file system path.
/// A backslash that doesn't escape a meta character is kept as-is.
pub fn unescape(value: &str) -> Cow<'_, str> {
    if !value.contains('\\') {
        return Cow::Borrowed(value);
    }

    let mut unescaped = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.peek()
            && wax::is_meta_character(*next)
        {
            continue;
        }

        unescaped.push(ch);
    }

    Cow::Owned(unescaped)
}

/// Return true if the pattern contains a `...` parent traversal segment.
#[inline]
pub fn has_parent_traversal(pattern: &str) -> bool {
    split_leading(pattern)
        .1
        .split('/')
        .any(|part| part == PARENT_TRAVERSAL)
}

/// Expand a `...` parent traversal segment into a pattern for its prefix, and one for each
/// parent directory of the prefix, up to the root that the pattern is relative to. For example,
/// `a/b/.../*.json` expands to `a/b/*.json`, `a/*.json`, and `*.json`. A leading `!`, `/`, or `./`
/// is kept on each pattern. If the pattern has no `...` segment, it's returned as-is.
///
/// Only 1 `...` segment is allowed, and it must be followed by a path that doesn't contain `**`,
/// as that would match nested and outside paths. Otherwise a [`GlobError`] is returned.
pub fn expand_parent_traversal(pattern: &str) -> Result<Vec<String>, GlobError> {
    let (leading, body) = split_leading(pattern);
    let parts = body.split('/').collect::<Vec<_>>();

    let Some(index) = parts.iter().position(|part| *part == PARENT_TRAVERSAL) else {
        return Ok(vec![pattern.to_owned()]);
    };

    let error = |reason: &str| GlobError::InvalidParentTraversal {
        glob: pattern.to_owned(),
        reason: reason.to_owned(),
    };

    let (prefix, tail) = (&parts[..index], &parts[index + 1..]);

    if tail.contains(&PARENT_TRAVERSAL) {
        return Err(error("only 1 is allowed per pattern"));
    }

    if tail.iter().all(|part| part.is_empty()) {
        return Err(error("a path is required after it"));
    }

    let tail = tail.join("/");

    if tail.contains("**") {
        return Err(error("globstars are not allowed after it"));
    }

    Ok((0..=prefix.len())
        .rev()
        .map(|depth| {
            if depth == 0 {
                format!("{leading}{tail}")
            } else {
                format!("{leading}{}/{tail}", prefix[..depth].join("/"))
            }
        })
        .collect())
}

// A leading `!`, `/`, or `./` isn't a path segment, as in `split_patterns`
fn split_leading(pattern: &str) -> (&str, &str) {
    let body = pattern
        .trim_start_matches(['!', '/'])
        .trim_start_matches("./");

    (&pattern[..pattern.len() - body.len()], body)
}

fn expand_parent_traversals<'a, I>(patterns: I) -> Result<Vec<String>, GlobError>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut expanded = vec![];

    for pattern in patterns {
        expanded.extend(expand_parent_traversal(pattern)?);
    }

    Ok(expanded)
}

/// Normalize a glob-based file path to use forward slashes. If the path contains
/// invalid UTF-8 characters, a [`GlobError`] is returned.
#[inline]
pub fn normalize<T: AsRef<Path>>(path: T) -> Result<String, GlobError> {
    let path = path.as_ref();

    match path.to_str() {
        Some(p) => {
            if p.contains('\\') {
                Ok(p.replace('\\', "/"))
            } else {
                Ok(p.to_owned())
            }
        }
        None => Err(GlobError::InvalidPath {
            path: path.to_path_buf(),
        }),
    }
}

/// Split a list of glob patterns into separate non-negated and negated patterns.
/// Negated patterns must start with `!`.
#[inline]
pub fn split_patterns<'glob, I, V>(patterns: I) -> (Vec<&'glob str>, Vec<&'glob str>)
where
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    let mut expressions = vec![];
    let mut negations = vec![];

    for pattern in patterns {
        let mut negate = false;
        let mut value = pattern.as_ref();

        while value.starts_with('!') || value.starts_with('/') {
            if let Some(neg) = value.strip_prefix('!') {
                negate = true;
                value = neg;
            } else if let Some(exp) = value.strip_prefix('/') {
                value = exp;
            }
        }

        value = value.trim_start_matches("./");

        if negate {
            negations.push(value);
        } else {
            expressions.push(value);
        }
    }

    (expressions, negations)
}

/// Walk the file system starting from the provided directory, and return all files and directories
/// that match the provided glob patterns. Use [`walk_files`] if you only want to return files.
#[inline]
#[instrument]
pub fn walk<'glob, P, I, V>(base_dir: P, patterns: I) -> Result<Vec<PathBuf>, GlobError>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    walk_internal(base_dir, patterns, false)
}

fn walk_internal<'glob, P, I, V>(
    base_dir: P,
    patterns: I,
    files_only: bool,
) -> Result<Vec<PathBuf>, GlobError>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    let base_dir = base_dir.as_ref();
    let instant = Instant::now();

    trace!(dir = ?base_dir, globs = ?patterns, "Finding files");

    let (expressions, negations) = split_patterns(patterns);
    let expressions = expand_parent_traversals(expressions)?;
    let mut negations = expand_parent_traversals(negations)?;
    negations.extend(
        GLOBAL_NEGATIONS
            .read()
            .unwrap()
            .iter()
            .map(|pattern| pattern.to_string()),
    );

    // An invalid negation pattern must surface as an error rather than panic.
    let negations_desc = negations.join(", ");
    let negations_set =
        wax::any(negations.iter().map(String::as_str)).map_err(|error| GlobError::Create {
            glob: negations_desc.clone(),
            error: Box::new(error),
        })?;

    let mut globs = vec![];
    let mut trees = BTreeMap::<&str, Vec<usize>>::new();

    // Patterns like `**/*.ts` and `**/*.md` would each read every directory, so walk
    // them together. Those with a prefix, like `src/**/*.ts`, can't be, as wax applies
    // negations relative to the prefix for directories that don't match the pattern.
    for (index, expression) in expressions.iter().enumerate() {
        let tree = if expression.starts_with("**/") {
            "**"
        } else {
            expression
        };

        globs.push(create_glob(expression)?);
        trees.entry(tree).or_default().push(index);
    }

    let mut matches = vec![vec![]; globs.len()];

    for (tree, indexes) in trees {
        let walker = create_glob(tree)?
            .walk_with_behavior(base_dir, LinkBehavior::ReadFile)
            .not(negations_set.clone())
            .map_err(|error| GlobError::Create {
                glob: negations_desc.clone(),
                error: Box::new(error),
            })?;

        // Entries that fail to be read, like a missing file, are skipped
        for entry in walker.flatten() {
            // Reuse the file type already resolved during the walk
            // instead of re-stat-ing every returned path afterwards.
            if files_only && !entry.file_type().is_file() {
                continue;
            }

            for index in &indexes {
                if globs[*index].is_match(entry.root_relative_paths().1) {
                    matches[*index].push(entry.path().to_path_buf());
                }
            }
        }
    }

    let paths = matches.into_iter().flatten().collect::<Vec<_>>();

    trace!(dir = ?base_dir, "Found {} in {:?}", paths.len(), instant.elapsed());

    Ok(paths)
}

/// Walk the file system starting from the provided directory, and return all files
/// that match the provided glob patterns. Use [`walk`] if you need directories as well.
#[inline]
pub fn walk_files<'glob, P, I, V>(base_dir: P, patterns: I) -> Result<Vec<PathBuf>, GlobError>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    walk_internal(base_dir, patterns, true)
}

/// Options to customize walking behavior.
#[derive(Debug, Default)]
pub struct GlobWalkOptions {
    pub cache: bool,
    pub ignore_dot_dirs: bool,
    pub ignore_dot_files: bool,
    pub log_results: bool,
    pub only_dirs: bool,
    pub only_files: bool,
}

impl GlobWalkOptions {
    /// Cache the results globally.
    pub fn cache(mut self) -> Self {
        self.cache = true;
        self
    }

    /// Only return directories.
    pub fn dirs(mut self) -> Self {
        self.only_dirs = true;
        self
    }

    /// Only return files.
    pub fn files(mut self) -> Self {
        self.only_files = true;
        self
    }

    /// Control directories that start with a `.`.
    pub fn dot_dirs(mut self, ignore: bool) -> Self {
        self.ignore_dot_dirs = ignore;
        self
    }

    /// Control files that start with a `.`.
    pub fn dot_files(mut self, ignore: bool) -> Self {
        self.ignore_dot_files = ignore;
        self
    }

    /// Log the results.
    pub fn log_results(mut self) -> Self {
        self.log_results = true;
        self
    }
}

/// Walk the file system starting from the provided directory, and return all files and directories
/// that match the provided glob patterns.
#[inline]
pub fn walk_fast<'glob, P, I, V>(base_dir: P, patterns: I) -> Result<Vec<PathBuf>, GlobError>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    walk_fast_with_options(base_dir, patterns, GlobWalkOptions::default())
}

/// Walk the file system starting from the provided directory, and return all files and directories
/// that match the provided glob patterns, and customize further with the provided options.
#[inline]
#[instrument]
pub fn walk_fast_with_options<'glob, P, I, V>(
    base_dir: P,
    patterns: I,
    options: GlobWalkOptions,
) -> Result<Vec<PathBuf>, GlobError>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    let mut paths = vec![];
    let patterns = patterns
        .into_iter()
        .map(|pattern| pattern.as_ref())
        .collect::<Vec<_>>();

    // Partitioning expands parent traversals, but can't return errors
    for pattern in &patterns {
        if has_parent_traversal(pattern) {
            expand_parent_traversal(pattern)?;
        }
    }

    let partitions = partition_patterns(base_dir, &patterns);
    let overlap = buckets_overlap(&partitions);

    for (dir, mut patterns) in partitions {
        patterns.sort();

        // Only run if the feature is enabled
        #[cfg(feature = "glob-cache")]
        if options.cache && !crate::envx::is_test() {
            let filters = (
                options.only_dirs,
                options.only_files,
                options.ignore_dot_dirs,
                options.ignore_dot_files,
            );

            paths.extend(
                GlobCache::instance().cache_walk(&dir, &patterns, filters, |d, p| {
                    internal_walk_with_retry(d, p, &options)
                })?,
            );

            continue;
        }

        paths.extend(internal_walk_with_retry(&dir, &patterns, &options)?);
    }

    if overlap {
        let mut seen = HashSet::with_capacity(paths.len());

        paths.retain(|path| seen.insert(path.clone()));
    }

    Ok(paths)
}

/// Return true if a bucket may match paths within a nested bucket, like `**/*.ts`
/// and `src/*`, in which case both walks return those paths. Buckets aren't merged
/// instead, as global negations and hidden root dirs apply relative to each bucket.
fn buckets_overlap(partitions: &BTreeMap<PathBuf, Vec<String>>) -> bool {
    partitions.iter().any(|(dir, patterns)| {
        // An upper bound of how deep the matches can be, without compiling
        let max_depth = patterns
            .iter()
            .filter(|pattern| !pattern.starts_with('!'))
            .map(|pattern| {
                if pattern.contains("**") || pattern.contains('<') {
                    usize::MAX
                } else {
                    pattern.split('/').count()
                }
            })
            .max()
            .unwrap_or(0);

        // Matches within a nested bucket are deeper than its relative depth
        partitions.keys().any(|other| {
            other != dir
                && other
                    .strip_prefix(dir)
                    .is_ok_and(|rel| rel.components().count() < max_depth)
        })
    })
}

fn internal_walk_with_retry(
    dir: &Path,
    patterns: &[String],
    options: &GlobWalkOptions,
) -> Result<Vec<PathBuf>, GlobError> {
    match internal_walk(dir, patterns, options, false) {
        // The walk is aborted when the rayon thread pool is too busy to run it,
        // which happens when many walks run in parallel on the same pool. Rather
        // than failing, retry on the current thread, which cannot be blocked by
        // other work, at the cost of being slower.
        Err(GlobError::WalkAborted { .. }) => {
            trace!(
                dir = ?dir,
                "Failed to walk directory in parallel, as the thread pool is too busy; retrying on the current thread",
            );

            internal_walk(dir, patterns, options, true)
        }
        result => result,
    }
}

fn internal_walk(
    dir: &Path,
    patterns: &[String],
    options: &GlobWalkOptions,
    serial: bool,
) -> Result<Vec<PathBuf>, GlobError> {
    trace!(dir = ?dir, globs = ?patterns, "Finding files");

    let instant = Instant::now();

    // Compiling the set often costs more than the walk itself,
    // so reuse it across walks with the same patterns
    #[cfg(feature = "glob-cache")]
    let globset = GlobSet::new_cached(patterns)?;
    #[cfg(not(feature = "glob-cache"))]
    let globset = GlobSet::new(patterns)?;

    let max_depth = max_traversal_depth(&globset);
    let mut paths = vec![];

    let mut add_path =
        |path: PathBuf, file_type: FileType, base_dir: &Path, globset: &GlobSet<'_>| {
            if file_type.is_file()
                && (options.only_dirs || options.ignore_dot_files && is_hidden_dot(&path))
            {
                return;
            }

            if file_type.is_dir()
                && (options.only_files || options.ignore_dot_dirs && is_hidden_dot(&path))
            {
                return;
            }

            if let Ok(suffix) = path.strip_prefix(base_dir)
                && globset.matches(suffix)
            {
                paths.push(path);
            }
        };

    if max_depth.is_none_or(|depth| depth > 1) {
        let ignore_dot_dirs = options.ignore_dot_dirs;
        let prune_set = create_prune_set(patterns)?;
        let root_dir = dir.to_path_buf();
        let mut walk = jwalk::WalkDir::new(dir)
            .follow_links(false)
            .skip_hidden(false);

        if let Some(max_depth) = max_depth {
            walk = walk.max_depth(max_depth);
        }

        // Walking on the current thread cannot be aborted by a busy pool
        if serial {
            walk = walk.parallelism(jwalk::Parallelism::Serial);
        }

        let walk = walk.process_read_dir(move |_depth, _path, _state, children| {
            for child in children.iter_mut().flatten() {
                // The root dir is yielded as its own child at depth 0,
                // and must always be read, as globs resolve from it
                if child.depth == 0 || !child.file_type.is_dir() {
                    continue;
                }

                let path = child.path();

                // Only ignore nested hidden dirs, but do not ignore if the root
                // dir is hidden, as globs resolve from it. Excluded dirs are
                // skipped as descending into them would only produce paths
                // that are filtered out again.
                let skip = (ignore_dot_dirs && is_hidden_dot(&path))
                    || prune_set.as_ref().is_some_and(|set| {
                        path.strip_prefix(&root_dir)
                            .is_ok_and(|suffix| set.is_match(suffix))
                    });

                if skip {
                    // The directory itself is still yielded, we simply
                    // do not read its children
                    child.read_children = None;
                }
            }
        });

        // Aborting the walk would otherwise return an incomplete list of paths,
        // which callers can't distinguish from an empty directory
        let aborted = |error: jwalk::Error| GlobError::WalkAborted {
            dir: dir.to_path_buf(),
            error: Box::new(error),
        };

        for entry in walk.try_into_iter().map_err(aborted)? {
            match entry {
                Ok(entry) => {
                    add_path(entry.path(), entry.file_type(), dir, &globset);
                }
                Err(error) => {
                    if error.is_busy() {
                        return Err(aborted(error));
                    }

                    // Individual entries may fail to be read (missing file,
                    // no permissions, etc), which shouldn't abort the walk
                    trace!(dir = ?dir, "Failed to read entry: {error}");
                }
            }
        }
    } else {
        for entry in fs::read_dir(dir)? {
            if let Ok(file_type) = entry.file_type() {
                add_path(entry.path(), file_type, dir, &globset);
            }
        }
    }

    trace!(
        dir = ?dir,
        results = ?if options.log_results {
            Some(&paths)
        } else {
            None
        },
        "Found {} in {:?}",
        paths.len(),
        instant.elapsed(),
    );

    Ok(paths)
}

/// Partition a list of patterns and a base directory into buckets, keyed by the common
/// parent directory. This helps to alleviate over-globbing on large directories.
pub fn partition_patterns<'glob, P, I, V>(
    base_dir: P,
    patterns: I,
) -> BTreeMap<PathBuf, Vec<String>>
where
    P: AsRef<Path> + Debug,
    I: IntoIterator<Item = &'glob V> + Debug,
    V: AsRef<str> + 'glob + ?Sized,
{
    let base_dir = base_dir.as_ref();
    let mut partitions = BTreeMap::new();
    let mut regular = vec![];
    let mut expanded = vec![];

    for pattern in patterns {
        let pattern = pattern.as_ref();

        // Errors can't be returned here, so invalid patterns are kept
        // as-is, and fail when they're compiled instead
        if has_parent_traversal(pattern)
            && let Ok(list) = expand_parent_traversal(pattern)
        {
            expanded.extend(list);
        } else {
            regular.push(pattern);
        }
    }

    // Sort patterns from smallest to longest glob,
    // so that we can create the necessary buckets correctly
    regular.sort_by_key(|a| a.len());

    // Negations restrict *every* bucket that could contain a match, not just the
    // one their literal prefix points at. Collect them up front (relative to the
    // base dir, without the leading `!`) and apply them to each bucket below,
    // re-relativized to that bucket. Routing a negation into its own bucket --
    // as this used to -- silently drops it from the broader buckets that its
    // positive counterpart actually walks.
    let negations = regular
        .iter()
        .copied()
        .chain(expanded.iter().map(String::as_str))
        .filter_map(|pattern| {
            pattern
                .strip_prefix('!')
                .map(|negation| negation.trim_start_matches("./").to_owned())
        })
        .collect::<Vec<_>>();

    // Expanded parent traversals are bucketed last, and never merged into an existing
    // bucket, so each ancestor is a shallow bucket of its own, instead of deepening the
    // walk of an ancestor bucket into every sibling directory
    let patterns = regular
        .into_iter()
        .map(|pattern| (pattern, true))
        .chain(expanded.iter().map(|pattern| (pattern.as_str(), false)));

    for (pattern, mergeable) in patterns {
        // Negations are handled separately below.
        if pattern.starts_with('!') {
            continue;
        }

        let mut dir = base_dir.to_path_buf();
        let mut glob_parts = vec![];
        let mut found = false;

        let parts = pattern
            .trim_start_matches("./")
            .split('/')
            .collect::<Vec<_>>();
        let last_index = parts.len() - 1;

        for (index, part) in parts.into_iter().enumerate() {
            if part.is_empty() {
                continue;
            }

            if found || index == last_index || is_glob(part) {
                glob_parts.push(part);
                found = true;
            } else {
                // Literal segments may contain escaped meta characters,
                // like `x\:y`, which must be unescaped for the file system
                dir = dir.join(unescape(part).as_ref());

                if mergeable && partitions.contains_key(&dir) {
                    found = true;
                }
            }
        }

        partitions
            .entry(dir)
            .or_insert(vec![])
            .push(glob_parts.join("/"));
    }

    if !negations.is_empty() {
        for (dir, value) in partitions.iter_mut() {
            for negation in &negations {
                if let Some(rel) = relativize_negation(base_dir, dir, negation) {
                    value.push(format!("!{rel}"));
                }
            }
        }
    }

    partitions
}

/// Re-express a negation (relative to `base_dir`, without the leading `!`) so it
/// applies within a specific bucket directory. Returns [`None`] when the negation
/// cannot match anything inside that bucket, so it can be skipped there.
fn relativize_negation(base_dir: &Path, bucket_dir: &Path, negation: &str) -> Option<String> {
    // Floating negations (leading `**`) match at any depth, so they apply to
    // every bucket unchanged.
    if negation.starts_with("**") {
        return Some(negation.to_owned());
    }

    // The base bucket sees paths exactly as authored.
    let Ok(bucket_rel) = bucket_dir.strip_prefix(base_dir) else {
        return Some(negation.to_owned());
    };

    if bucket_rel.as_os_str().is_empty() {
        return Some(negation.to_owned());
    }

    // A non-UTF-8 bucket path can't be compared against string globs; keep the
    // negation as-is so we err toward excluding rather than leaking files.
    let Some(bucket_rel) = bucket_rel.to_str() else {
        return Some(negation.to_owned());
    };
    let bucket_rel = bucket_rel.replace('\\', "/");

    let mut neg_parts = negation.split('/');

    for bucket_part in bucket_rel.split('/') {
        match neg_parts.next() {
            // `**` spans this bucket segment and any deeper ones, so the
            // remainder (including the `**`) applies within the bucket.
            Some("**") => {
                let rest = std::iter::once("**")
                    .chain(neg_parts)
                    .collect::<Vec<_>>()
                    .join("/");

                return Some(rest);
            }
            // Consume a literal or wildcard segment that matches this bucket
            // segment and keep descending.
            Some(neg_part)
                if neg_part == bucket_part
                    || (!is_glob(neg_part) && unescape(neg_part) == bucket_part)
                    || segment_matches(neg_part, bucket_part) =>
            {
                continue;
            }
            // The negation diverges from this bucket's path, so it can't match
            // anything inside it.
            Some(_) => return None,
            // The negation is a proper prefix of the bucket path and did not end
            // in `**`, so it targets an ancestor entry, not this bucket's files.
            None => return None,
        }
    }

    let rest = neg_parts.collect::<Vec<_>>();

    if rest.is_empty() {
        // The negation names the bucket directory itself; a glob without a
        // trailing wildcard doesn't match the directory's contents.
        None
    } else {
        Some(rest.join("/"))
    }
}

fn segment_matches(pattern: &str, segment: &str) -> bool {
    is_glob(pattern) && create_glob(pattern).is_ok_and(|glob| glob.is_match(Path::new(segment)))
}

/// Extract the directory portion of a negated pattern that excludes an entire
/// subtree, like `dist/**` -> `dist`. Returns [`None`] for patterns that only
/// exclude specific entries, as those directories must still be traversed.
fn subtree_negation_dir(pattern: &str) -> Option<&str> {
    for suffix in ["/**/*", "/**"] {
        if let Some(prefix) = pattern.strip_suffix(suffix) {
            return if prefix.is_empty() {
                None
            } else {
                Some(prefix)
            };
        }
    }

    None
}

/// Create a matcher of directories that can be skipped entirely while walking,
/// as every path within them is excluded by a negated pattern. Without this,
/// negations only filter results *after* the walk has descended into them,
/// making an excluded directory just as expensive as an included one.
fn create_prune_set(patterns: &[String]) -> Result<Option<Arc<Any<'static>>>, GlobError> {
    let (_, negations) = split_patterns(patterns);

    #[cfg(feature = "glob-cache")]
    {
        GlobCache::instance().cache_prune_set(&negations, compile_prune_set)
    }

    #[cfg(not(feature = "glob-cache"))]
    {
        compile_prune_set(&negations).map(|set| set.map(Arc::new))
    }
}

fn compile_prune_set(negations: &[&str]) -> Result<Option<Any<'static>>, GlobError> {
    let global_negations = GLOBAL_NEGATIONS.read().unwrap();
    let mut globs = vec![];

    for pattern in negations
        .iter()
        .copied()
        .chain(global_negations.iter().copied())
    {
        if let Some(dir) = subtree_negation_dir(pattern) {
            globs.push(create_glob(dir)?.into_owned());
        }
    }

    if globs.is_empty() {
        return Ok(None);
    }

    any_glob(globs, "<negations>").map(Some)
}

// Derived from the already compiled expressions, as compiling
// each pattern again just for its depth is expensive
fn max_traversal_depth(globset: &GlobSet<'_>) -> Option<usize> {
    match globset.expressions.depth() {
        Variance::Invariant(depth) => Some(depth.max(1)),
        Variance::Variant(range) => match range.upper() {
            Boundedness::Bounded(depth) => Some(depth.get()),
            Boundedness::Unbounded => None,
        },
    }
}

fn is_hidden_dot(path: &Path) -> bool {
    path.file_name()
        .and_then(|file| file.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn depth(values: &[&str]) -> Option<usize> {
        max_traversal_depth(&GlobSet::new(values).unwrap())
    }

    #[test]
    fn detects_bounded_traversal_depth() {
        assert_eq!(depth(&["*"]), Some(1));
        assert_eq!(depth(&["*/moon.yml"]), Some(2));
        assert_eq!(depth(&["a/*/file.txt"]), Some(3));
        assert_eq!(depth(&["*/moon.yml", "a/*/file.txt"]), Some(3));
        assert_eq!(depth(&["{a,b/c}/*.ts"]), Some(3));
    }

    #[test]
    fn detects_unbounded_traversal_depth() {
        assert_eq!(depth(&["**/*"]), None);
        assert_eq!(depth(&["*/moon.yml", "**/*.rs"]), None);
    }

    #[test]
    fn detects_overlapping_buckets() {
        let overlap = |values: &[&str]| buckets_overlap(&partition_patterns("/root", values));

        // Ancestor walks without a depth limit
        assert!(overlap(&["a/b/*", "a/**/*.tsx"]));
        assert!(overlap(&["**/file.txt", "dir/sub/**/*"]));

        // Ancestor's depth reaches into the nested bucket
        assert!(overlap(&["*/*.ts", "a/file.json"]));

        // Ancestor's depth stops before the nested bucket
        assert!(!overlap(&["package.json", "src/**/*"]));
        assert!(!overlap(&["*.json", "a/b/**/*"]));

        // Siblings
        assert!(!overlap(&["foo/**/*", "bar/**/*"]));
    }

    #[test]
    fn extracts_subtree_negation_dirs() {
        assert_eq!(subtree_negation_dir("dist/**"), Some("dist"));
        assert_eq!(subtree_negation_dir("dist/**/*"), Some("dist"));
        assert_eq!(
            subtree_negation_dir("**/node_modules/**"),
            Some("**/node_modules")
        );
        assert_eq!(subtree_negation_dir("a/*/target/**"), Some("a/*/target"));

        // Not entire subtrees, so they must still be traversed
        assert_eq!(subtree_negation_dir("dist"), None);
        assert_eq!(subtree_negation_dir("dist/*.map"), None);
        assert_eq!(subtree_negation_dir("**/*.log"), None);
        assert_eq!(subtree_negation_dir("**"), None);
    }

    #[test]
    fn creates_prune_set_from_negations() {
        let set = create_prune_set(&patterns(&["**/*.txt", "!heavy/**", "!**/target/**"]))
            .unwrap()
            .unwrap();

        assert!(set.is_match(Path::new("heavy")));
        assert!(set.is_match(Path::new("target")));
        assert!(set.is_match(Path::new("nested/target")));

        assert!(!set.is_match(Path::new("nested/heavy")));
        assert!(!set.is_match(Path::new("wanted")));
    }

    #[test]
    fn creates_prune_set_from_global_negations() {
        let set = create_prune_set(&patterns(&["**/*.txt"])).unwrap().unwrap();

        // Globals: `**/.{git,svn}/**` and `node_modules/**`
        assert!(set.is_match(Path::new(".git")));
        assert!(set.is_match(Path::new("nested/.git")));
        assert!(set.is_match(Path::new("node_modules")));

        // Only excluded at the root, so nested ones must be traversed
        assert!(!set.is_match(Path::new("nested/node_modules")));

        // Not a subtree negation, so it must not prune
        assert!(!set.is_match(Path::new(".DS_Store")));
    }

    #[test]
    fn ignores_negations_for_traversal_depth() {
        assert_eq!(depth(&["*", "!**/target/**"]), Some(1));
    }
}
