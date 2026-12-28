use crate::{
    measure::identity, platform, utils::run_command_capture_with_timeout, Caches, CleanCategory,
    Plan, ScanConfig, ScanRequest, Target,
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const GIT_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitGuardResult {
    Untracked,
    Tracked,
    Unavailable,
}

fn find_git_repo_root(path: &Path) -> Option<PathBuf> {
    let start = path.parent()?;
    for ancestor in start.ancestors() {
        let dot_git = ancestor.join(".git");
        if dot_git.symlink_metadata().is_ok() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub(crate) fn check_git_tracked(artifact_path: &Path) -> GitGuardResult {
    let Some(repo_root) = find_git_repo_root(artifact_path) else {
        return GitGuardResult::Unavailable;
    };
    let Ok(rel) = artifact_path.strip_prefix(&repo_root) else {
        return GitGuardResult::Unavailable;
    };
    let (Some(repo_str), Some(rel_str)) = (repo_root.to_str(), rel.to_str()) else {
        return GitGuardResult::Unavailable;
    };

    match run_command_capture_with_timeout(
        "git",
        &["-C", repo_str, "ls-files", "-z", "--", rel_str],
        GIT_CHECK_TIMEOUT,
    ) {
        Ok(stdout) => {
            if stdout.is_empty() {
                GitGuardResult::Untracked
            } else {
                GitGuardResult::Tracked
            }
        }
        Err(_) => GitGuardResult::Unavailable,
    }
}

type Id = (u64, u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Recovery {
    Rebuildable,
    Downloadable,
    Expensive,
    Sensitive,
    Unknown,
}
impl Recovery {
    pub fn impact(self) -> &'static str {
        match self{
Self::Rebuildable=>"Local build outputs. Rebuild time varies. Dependencies may need network and login.",
Self::Downloadable=>"Archives must be downloaded again. Network and authentication may be needed. Offline copies may be lost.",
Self::Expensive=>"Large download or slow rebuild. Time unknown. Network and login may be required. Local edits may be lost.",
Self::Sensitive=>"Blocked. Credentials or user-managed files could be lost.",
Self::Unknown=>"Blocked. Cannot verify recovery. Possible permanent data loss."
}
    }
}
#[derive(Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct Stamp {
    pub id: Id,
    pub links: u64,
    pub dir: bool,
    pub len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    changed: Option<(i64, i64)>,
}
impl Stamp {
    // Removing an earlier link changes nlink and ctime on the same inode.
    pub(crate) fn matches_file(&self, expected: &Self, removed_links: u64) -> bool {
        if removed_links == 0 {
            return self == expected;
        }
        self.id == expected.id
            && !self.dir
            && !expected.dir
            && expected.links.checked_sub(removed_links) == Some(self.links)
            && self.len == expected.len
            && self.created == expected.created
            && self.modified == expected.modified
    }

    pub(crate) fn newer_than(&self, other: &Self) -> bool {
        if self.changed > other.changed {
            return true;
        }
        self.modified > other.modified || self.created.is_some_and(|t| t > other.modified)
    }

    pub(crate) fn future_modified(&self) -> bool {
        self.modified > SystemTime::now()
    }
}
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Snapshot {
    pub path: PathBuf,
    root: PathBuf,
    pub provider: &'static str,
    pub evidence: String,
    pub ancestors: Vec<Id>,
    manifest: Option<(PathBuf, Stamp)>,
    lockfile: Option<Stamp>,
    pub entries: BTreeMap<PathBuf, Stamp>,
    risk: Recovery,
    wsl: bool,
}
fn require(ok: bool) -> std::io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "unverified scope, type, ownership, mount or link",
        ))
    }
}
#[cfg(unix)]
fn owned(_: &Path, m: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.uid() == unsafe { libc::geteuid() }
}
#[cfg(windows)]
fn owned(p: &Path, _: &fs::Metadata) -> bool {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        System::Threading::*,
    };
    let name: Vec<_> = p.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut buf = [0usize; 128];
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        );
        CloseHandle(token);
        if ok == 0 {
            return false;
        }
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        if GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        ) != 0
        {
            return false;
        }
        let same =
            !owner.is_null() && EqualSid(owner, (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid) != 0;
        LocalFree(descriptor);
        same
    }
}
pub(crate) fn stamp(p: &Path) -> std::io::Result<Stamp> {
    scoped_stamp(p, false)
}

pub(crate) fn scoped_stamp(p: &Path, track_writes: bool) -> std::io::Result<Stamp> {
    let m = p.symlink_metadata()?;
    require(!platform::link(&m) && (m.is_dir() || m.is_file()))?;
    if !owned(p, &m) {
        return Err(std::io::Error::other(
            "cannot verify current user ownership",
        ));
    }
    // Moving the top-level directory changes its own change time. Keep write
    // evidence on files even when an editor restores the modification time.
    let info = crate::measure::file_identity(p, &m, track_writes && m.is_file())?;
    Ok(Stamp {
        id: info.id,
        links: if m.is_file() { info.links } else { 0 },
        dir: m.is_dir(),
        len: m.len(),
        modified: m.modified()?,
        created: m.created().ok(),
        changed: info.changed,
    })
}
pub(crate) fn parents(p: &Path) -> std::io::Result<Vec<Id>> {
    let mut ids = vec![];
    for a in p.ancestors().skip(1) {
        let m = a.symlink_metadata()?;
        require(m.is_dir() && !platform::link(&m))?;
        ids.push(identity(a, &m)?);
    }
    Ok(ids)
}
pub(crate) fn protected(p: &Path) -> bool {
    let Some(home) = dirs::home_dir().and_then(|h| h.canonicalize().ok()) else {
        return true;
    };
    p.parent().is_none()
        || home.starts_with(p)
        || platform::is_blocked_path(p)
        || [
            ".cargo/bin",
            ".rustup",
            ".ssh",
            ".gnupg",
            ".git",
            "AppData/Local/Programs",
        ]
        .iter()
        .any(|v| p.starts_with(home.join(v)))
        || [
            "CARGO_HOME",
            "RUSTUP_HOME",
            "GOCACHE",
            "GOMODCACHE",
            "GOROOT",
            "GOPATH",
            "XDG_CACHE_HOME",
            "UV_CACHE_DIR",
            "PIP_CACHE_DIR",
            "NPM_CONFIG_CACHE",
            "npm_config_cache",
            "BUN_INSTALL_CACHE_DIR",
            "PLAYWRIGHT_BROWSERS_PATH",
        ]
        .iter()
        .filter_map(std::env::var_os)
        .filter_map(|v| fs::canonicalize(v).ok())
        .any(|v| v.starts_with(p))
        || std::env::current_exe().is_ok_and(|v| v.starts_with(p))
}
impl Snapshot {
    pub(crate) fn check_local(&self, path: &Path) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        if self.wsl {
            return crate::wsl_scope::local(path);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = path;
        Ok(())
    }

    pub fn entry_stamp(&self, path: &Path) -> std::io::Result<Stamp> {
        scoped_stamp(path, self.provider != "go-build")
    }

    /// Only the receipt verifier may authorize deletion of this exact tree.
    /// No provider discovery or lookup of the original project is needed.
    pub(crate) fn trashed(path: &Path) -> std::io::Result<Self> {
        platform::validate_root(path).map_err(std::io::Error::other)?;
        let ancestors = parents(path)?;
        let root = path
            .parent()
            .ok_or_else(|| std::io::Error::other("missing Trash parent"))?;
        let volume = stamp(root)?.id.0;
        #[cfg(target_os = "linux")]
        let mount = mount_id(root)?;
        let mut entries = BTreeMap::new();
        for entry in walkdir::WalkDir::new(path)
            .follow_root_links(false)
            .same_file_system(true)
        {
            let entry = entry?;
            let p = entry.path();
            let m = scoped_stamp(p, true)?;
            require(m.id.0 == volume && (p != path || m.dir))?;
            #[cfg(target_os = "linux")]
            require(mount_id(p)? == mount)?;
            entries.insert(
                p.strip_prefix(path)
                    .map_err(std::io::Error::other)?
                    .to_owned(),
                m,
            );
        }
        Ok(Self {
            path: path.to_owned(),
            root: root.to_owned(),
            provider: "trash",
            evidence: String::new(),
            ancestors,
            manifest: None,
            lockfile: None,
            entries,
            risk: Recovery::Unknown,
            wsl: false,
        })
    }

    pub(crate) fn risk(&self) -> Recovery {
        self.risk
    }

    pub(crate) fn manifest_path(&self) -> Option<&Path> {
        self.manifest.as_ref().map(|(path, _)| path.as_path())
    }

    pub(crate) fn selectable(&self) -> bool {
        !matches!(self.risk, Recovery::Unknown | Recovery::Sensitive)
    }

    pub fn project(path: &Path, root: &Path, excludes: &[PathBuf]) -> Result<Self, String> {
        Self::project_with_git(path, root, excludes, None)
    }

    pub(crate) fn worktree(path: &Path, checkout: &Path) -> Result<Self, String> {
        Self::capture(path, checkout, "worktree").map_err(|e| e.to_string())
    }

    pub(crate) fn project_with_git(
        path: &Path,
        root: &Path,
        excludes: &[PathBuf],
        prechecked_git: Option<GitGuardResult>,
    ) -> Result<Self, String> {
        let snap = Self::capture(path, root, "projects").map_err(|e| e.to_string())?;
        if is_pinned_or_excluded(&snap.path, &[], excludes) {
            return Err("pinned path".into());
        }
        if let Some(name) = snap.path.file_name().and_then(|n| n.to_str()) {
            if matches!(name, "dist" | "build" | ".next" | ".nuxt") {
                let guard = prechecked_git.unwrap_or_else(|| check_git_tracked(&snap.path));
                match guard {
                    GitGuardResult::Tracked => return Err("contains git-tracked files".into()),
                    GitGuardResult::Unavailable if matches!(name, "dist" | "build") => {
                        return Err("repository evidence unavailable for aggressive match".into());
                    }
                    GitGuardResult::Untracked | GitGuardResult::Unavailable => {}
                }
            }
        }
        Ok(snap)
    }
    pub fn matches_tree(&self, base: &Path) -> bool {
        #[cfg(target_os = "linux")]
        if self.wsl {
            let mut count = 0;
            let mut matches = true;
            let errors = crate::walk::guarded(
                base,
                &false.into(),
                Some(&crate::wsl_scope::local),
                |p, _| {
                    count += 1;
                    matches &= p
                        .strip_prefix(base)
                        .ok()
                        .and_then(|rel| self.entries.get(rel))
                        .is_some_and(|expected| self.entry_stamp(p).is_ok_and(|m| &m == expected));
                    matches
                },
            );
            return matches && errors.is_empty() && count == self.entries.len();
        }
        #[cfg(target_os = "linux")]
        let Ok(mount) = mount_id(base) else {
            return false;
        };
        let mut count = 0;
        for e in walkdir::WalkDir::new(base).follow_root_links(false) {
            let Ok(e) = e else { return false };
            let Ok(rel) = e.path().strip_prefix(base) else {
                return false;
            };
            let Some(expected) = self.entries.get(rel) else {
                return false;
            };
            if !self.entry_stamp(e.path()).is_ok_and(|m| &m == expected) {
                return false;
            }
            #[cfg(target_os = "linux")]
            if mount_id(e.path()).ok() != Some(mount) {
                return false;
            }
            count += 1;
        }
        count == self.entries.len()
    }
    // Go owns all two-hex buckets and log.txt. The root, fuzz corpus and
    // unrelated top-level files are outside the command's deletion scope.
    pub(crate) fn go_build(build: &Path, home: &Path) -> std::io::Result<Self> {
        platform::validate_root(build).map_err(std::io::Error::other)?;
        require(build == platform::go_cache_fallback(home) && build.starts_with(home))?;
        let path = build.canonicalize()?;
        let root = home.canonicalize()?;
        require(
            path == root.join(build.strip_prefix(home).map_err(std::io::Error::other)?)
                && path != root
                && !platform::is_blocked_path(&path),
        )?;
        let ancestors = parents(&path)?;
        let cache = stamp(&path)?;
        require(cache.dir)?;
        let device = cache.id.0;
        #[cfg(target_os = "linux")]
        let mount = mount_id(&path)?;
        let mut entries = BTreeMap::from([(PathBuf::new(), cache)]);
        for entry in walkdir::WalkDir::new(&path)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| e.depth() != 1 || crate::cleaners::go::build_entry(e.file_name()))
        {
            let entry = entry?;
            let p = entry.path();
            let m = match stamp(p) {
                // Go trims old files while other builds are running.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && entry.depth() > 1 => continue,
                result => result?,
            };
            require(m.id.0 == device)?;
            #[cfg(target_os = "linux")]
            require(mount_id(p)? == mount)?;
            let rel = p.strip_prefix(&path).unwrap();
            let name = entry.file_name().to_string_lossy();
            match entry.depth() {
                1 if name == "log.txt" => require(!m.dir)?,
                1 => require(m.dir && !protected(p))?,
                2 => {
                    // Go also stores executables in <hash>-d/<binary>.
                    require(
                        name.len() == 66
                            && name
                                .get(..64)
                                .is_some_and(|hash| hash.bytes().all(|b| b.is_ascii_hexdigit()))
                            && (name.ends_with("-d") || (!m.dir && name.ends_with("-a"))),
                    )?;
                }
                3 => require(
                    !m.dir
                        && !name.starts_with('.')
                        && !name.ends_with(".key")
                        && !name.ends_with(".pem"),
                )?,
                _ => return Err(std::io::Error::other("unexpected Go cache layout")),
            }
            entries.insert(rel.to_owned(), m);
        }
        Ok(Self {
            path, root, provider: "go-build",
            evidence: "go clean -cache clears all build and test entries, including new ones. Keeps modules and fuzz inputs".into(),
            ancestors,
            manifest: None,
            lockfile: None,
            entries,
            risk: Recovery::Rebuildable,
            wsl: false,
        })
    }

    pub(crate) fn refresh_go_build(&self) -> std::io::Result<Self> {
        let home = dirs::home_dir().ok_or_else(|| std::io::Error::other("home unavailable"))?;
        let current = Self::go_build(&platform::go_cache_fallback(&home), &home)?;
        require(
            current.path == self.path
                && current.root == self.root
                && current.ancestors == self.ancestors
                && current.entries[Path::new("")].id == self.entries[Path::new("")].id,
        )?;
        Ok(current)
    }

    pub fn valid(&self) -> bool {
        if self.provider == "worktree" {
            return crate::worktree_artifacts::verify(&self.path, &self.root)
                .is_ok_and(|snapshot| snapshot == *self);
        }
        #[cfg(target_os = "linux")]
        if self.wsl {
            let mut paths = vec![];
            let errors = crate::walk::guarded(
                &self.path,
                &false.into(),
                Some(&crate::wsl_scope::local),
                |p, _| {
                    paths.push(p.to_owned());
                    true
                },
            );
            return errors.is_empty()
                && Self::capture_inner(
                    &self.path,
                    &self.root,
                    self.provider,
                    Some(&crate::wsl_scope::local),
                    &paths,
                )
                .is_ok_and(|s| s == *self);
        }
        Self::capture(&self.path, &self.root, self.provider).is_ok_and(|s| s == *self)
    }
    fn capture(path: &Path, root: &Path, provider: &'static str) -> std::io::Result<Self> {
        Self::capture_inner(path, root, provider, None, &[])
    }
    fn capture_inner(
        path: &Path,
        root: &Path,
        provider: &'static str,
        guard: crate::walk::Guard<'_>,
        paths: &[PathBuf],
    ) -> std::io::Result<Self> {
        use Recovery::*;
        if let Some(check) = guard {
            check(root)?;
            check(path)?;
        }
        let absolute = std::path::absolute(path)?;
        platform::validate_root(&absolute).map_err(std::io::Error::other)?;
        require(!platform::link(&absolute.symlink_metadata()?))?;
        let path = absolute.canonicalize()?;
        let root = root.canonicalize()?;
        require(path != root && path.starts_with(&root) && !protected(&path))?;
        let parent = path.parent().unwrap();
        let parent_id = stamp(parent)?.id;
        #[cfg(target_os = "linux")]
        let mount = mount_id(parent)?;
        let ancestors = parents(&path)?;
        let name = path.file_name().unwrap().to_string_lossy();
        let worktree = provider == "worktree";
        if provider == "projects" {
            // Also runs during final validation. A checkout may have become
            // linked since the original project preview.
            crate::worktree_artifacts::check_legacy_scope(parent)?;
        }
        let mut manifest = None;
        let mut lockfile = None;
        let (mut risk, evidence) = if provider == "projects" || worktree {
            let custom_cargo = worktree && crate::worktree_artifacts::custom_cargo_name(&name);
            let (file, risk) = match name.as_ref() {
                "target" => ("Cargo.toml", Rebuildable),
                _ if custom_cargo => ("Cargo.toml", Rebuildable),
                "node_modules" => ("package.json", Expensive),
                ".next" | ".nuxt" | ".turbo" | ".parcel-cache" | "dist" | "build" => {
                    ("package.json", Expensive)
                }
                "__pycache__" => ("pyproject.toml", Rebuildable),
                _ => {
                    return Err(std::io::Error::other(
                        "unverified or user-managed build directory",
                    ))
                }
            };
            let manifest_path = if custom_cargo {
                crate::worktree_artifacts::cargo_manifest(parent, &root)?
            } else {
                parent.join(file)
            };
            let m = scoped_stamp(&manifest_path, worktree)?;
            require(!m.dir && m.len > 0 && (!worktree || m.id.0 == parent_id.0))?;
            manifest = Some((manifest_path, m));
            if worktree && name == "node_modules" {
                let lock = scoped_stamp(&parent.join("package-lock.json"), true).map_err(|_| {
                    std::io::Error::other("cannot verify adjacent npm package-lock.json")
                })?;
                require(!lock.dir && lock.id.0 == parent_id.0)?;
                lockfile = Some(lock);
            }
            (risk, file)
        } else {
            require(parent == root)?;
            match provider {
                "cargo" => (Downloadable, "Cargo registry archive bucket"),
                "go" if name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    (Rebuildable, "Go build hash bucket")
                }
                "npm" if name == "_cacache" => (Downloadable, "npm content store"),
                "playwright"
                    if ["chromium-", "firefox-", "webkit-"].iter().any(|prefix| {
                        name.strip_prefix(prefix)
                            .is_some_and(|n| n.parse::<u64>().is_ok())
                    }) =>
                {
                    (Expensive, "Playwright browser revision")
                }
                _ => return Err(std::io::Error::other("unverified cache layout")),
            }
        };
        let mut entries = BTreeMap::new();
        let mut record = |p: &Path| -> std::io::Result<()> {
            if let Some(check) = guard {
                check(p)?;
            }
            let m = scoped_stamp(p, true)?;
            #[cfg(target_os = "linux")]
            require(mount_id(p)? == mount)?;
            require(m.id.0 == parent_id.0 && (p != path || m.dir))?;
            let n = p.file_name().unwrap().to_string_lossy().to_lowercase();
            let rel = p.strip_prefix(&path).unwrap();
            if [
                ".ssh",
                ".git",
                ".npmrc",
                ".netrc",
                "credentials",
                "credentials.toml",
                "id_rsa",
                ".aws",
            ]
            .contains(&n.as_str())
                || n.starts_with(".env")
                || n.ends_with(".pem")
                || n.ends_with(".key")
            {
                risk = Sensitive
            } else if !worktree && risk != Sensitive && !m.dir {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                let ok = match provider {
                    "projects" if name == "target" => {
                        matches!(
                            n.as_str(),
                            ".rustc_info.json" | "cachedir.tag" | ".cargo-lock"
                        ) || ((rel.starts_with("debug") || rel.starts_with("release"))
                            && matches!(ext, "rlib" | "rmeta"))
                    }
                    "projects" if name == "__pycache__" => ext == "pyc",
                    "cargo" => ext == "crate",
                    "go" => {
                        n.len() == 66
                            && n.get(..64)
                                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
                            && (n.ends_with("-a") || n.ends_with("-d"))
                    }
                    "npm" => npm_blob(rel),
                    "projects" if name == "node_modules" => {
                        rel.components().count() >= 2
                            && matches!(n.as_str(), "package.json" | "license" | "readme.md")
                            || rel.components().count() >= 2
                                && matches!(ext, "js" | "mjs" | "cjs" | "ts" | "css" | "map")
                    }
                    "projects" if matches!(name.as_ref(), ".next" | ".nuxt" | "dist" | "build") => {
                        true
                    }
                    "playwright" => {
                        matches!(
                            n.as_str(),
                            "installation_complete" | "dependencies_validated"
                        ) || matches!(ext, "pak" | "dat" | "so" | "dll" | "dylib")
                    }
                    _ => false,
                };
                if !ok {
                    risk = Unknown
                }
            }
            entries.insert(rel.to_owned(), m);
            Ok(())
        };
        if guard.is_some() {
            require(paths.first().is_some_and(|p| p == &path))?;
            for p in paths {
                record(p)?;
            }
        } else {
            for entry in walkdir::WalkDir::new(&path)
                .follow_root_links(false)
                .same_file_system(true)
            {
                record(entry?.path())?;
            }
        }
        require(entries.values().any(|m| !m.dir))?;
        if name == "node_modules"
            && !entries
                .iter()
                .any(|(p, m)| !m.dir && p.ends_with("package.json"))
        {
            risk = Unknown
        }
        if provider == "playwright" && !entries.contains_key(Path::new("INSTALLATION_COMPLETE")) {
            risk = Unknown
        }
        Ok(Self {
            path,
            root,
            provider,
            evidence: evidence.into(),
            ancestors,
            manifest,
            lockfile,
            entries,
            risk,
            wsl: guard.is_some(),
        })
    }
}
impl Target {
    /// Source row in the report returned by the same combined review scan.
    pub fn wsl_row_index(&self) -> Option<usize> {
        self.wsl_row
    }

    pub fn recovery(&self) -> Recovery {
        self.snapshot.as_ref().map_or(Recovery::Unknown, |s| s.risk)
    }
    pub fn selectable(&self) -> bool {
        !matches!(self.recovery(), Recovery::Unknown | Recovery::Sensitive)
    }
    pub fn selected(&self) -> bool {
        self.wsl_row.is_none() && self.recovery() == Recovery::Rebuildable
    }
    pub fn evidence(&self) -> &str {
        match &self.snapshot {
            Ok(s) => &s.evidence,
            Err(e) => e,
        }
    }
    pub fn path(&self) -> Option<&Path> {
        self.snapshot.as_ref().ok().map(|s| s.path.as_path())
    }
}
pub(crate) fn total<'a>(rows: impl Iterator<Item = &'a Target>) -> u64 {
    let mut ids = HashSet::new();
    rows.map(|r| match &r.snapshot {
        Ok(s) => s
            .entries
            .values()
            .filter(|v| !v.dir && ids.insert(v.id))
            .map(|v| v.len)
            .sum(),
        Err(_) => r.size,
    })
    .sum()
}
pub(crate) fn globals(plan: &mut Plan, c: Caches, mode: crate::DeleteMode) {
    use CleanCategory::*;
    let req = global_request(c);

    for (enabled, cat) in [
        (c.docker, Docker),
        (c.jvm, Jvm),
        (c.system && !cfg!(target_os = "macos"), System),
    ] {
        if enabled {
            plan.skipped.push(crate::cleaners::skipped_result(
                &cat.to_string(),
                cat,
                "external or unverified cleanup scope",
            ))
        }
    }
    if req.ecosystems.is_empty() {
        return;
    }
    let Some(home) = dirs::home_dir() else { return };
    let mut report = Plan::inspect(&req, &false.into());
    if c.go && mode == crate::DeleteMode::Permanent {
        let build = platform::go_cache_fallback(&home);
        let overlapping_modules = report.rows.iter().any(|row| {
            row.provider == "go"
                && row.evidence.ends_with("GOMODCACHE")
                && is_pinned_or_excluded(&build, std::slice::from_ref(&row.path), &[])
        });
        report.rows.retain(|row| {
            if row.provider != "go" || row.path != build {
                return true;
            }
            let snapshot = if !overlapping_modules
                && row.complete
                && row.warnings.is_empty()
                && matches!(row.evidence.as_str(), "GOCACHE" | "go env" | "Go default")
            {
                Snapshot::go_build(&build, &home)
                    .and_then(|s| {
                        require(s.entries.values().any(|m| !m.dir))?;
                        Ok(s)
                    })
                    .map_err(|e| e.to_string())
            } else {
                Err("Incomplete or unverified Go build cache".into())
            };
            plan.targets.push(Target {
                wsl_row: None,
                label: "Go Cache / Entire build and test cache".into(),
                category: Go,
                size: row.bytes.unwrap_or_default(),
                action: crate::Action::Project(build.clone()),
                snapshot,
            });
            false
        });
    }
    from_report(plan, &home, &report, None, None);
}

pub(crate) fn global_request(c: Caches) -> ScanRequest {
    let mut req = ScanRequest::default();
    for (enabled, names) in [
        (c.go, "go gopls golangci-lint"),
        (c.rust, "cargo"),
        (c.node, "npm pnpm yarn bun playwright"),
        (c.python, "pip uv"),
        (c.system && cfg!(target_os = "macos"), "macos"),
    ] {
        if enabled {
            req.ecosystems
                .extend(names.split_whitespace().map(String::from))
        }
    }
    req
}

impl Plan {
    /// Native side of a combined Windows and WSL review. Keep measurements
    /// for blocked rows without changing selection defaults for native scans.
    pub fn combined_globals(
        cancel: &std::sync::atomic::AtomicBool,
    ) -> std::io::Result<(Plan, crate::ScanReport)> {
        let home = crate::providers::home(None)?;
        Ok(Self::measured_globals(cancel, &home, None))
    }

    pub(crate) fn measured_globals(
        cancel: &std::sync::atomic::AtomicBool,
        home: &Path,
        guard: crate::walk::Guard<'_>,
    ) -> (Plan, crate::ScanReport) {
        let request = global_request(Caches {
            go: true,
            rust: true,
            node: true,
            python: true,
            ..Caches::default()
        });
        let (report, buckets) = Self::inspect_guarded(&request, cancel, guard, true);
        let mut plan = Plan::default();
        from_report(&mut plan, home, &report, guard, Some(&buckets));
        finish(&mut plan, &[]);
        (plan, report)
    }
}

pub(crate) fn from_report(
    plan: &mut Plan,
    home: &Path,
    report: &crate::ScanReport,
    guard: crate::walk::Guard<'_>,
    measured: Option<&[crate::measure::Buckets]>,
) {
    use CleanCategory::*;
    for w in &report.warnings {
        plan.skipped
            .push(crate::cleaners::skipped_result("Discovery", System, w))
    }
    for (index, row) in report.rows.iter().enumerate() {
        let wsl_row = measured.map(|_| index);
        let category = match row.provider {
            "cargo" => Rust,
            "go" | "gopls" | "golangci-lint" => Go,
            "pip" | "uv" => Python,
            "macos" => System,
            _ => Node,
        };
        let p = &row.path;
        let approved = match row.provider {
            "cargo" => p == &home.join(".cargo/registry/cache"),
            #[cfg(target_os = "macos")]
            "go" if row.evidence == crate::providers::GO_FALLBACK => false,
            "go" => p == &platform::go_cache_fallback(home),
            "npm" => p == &platform::npm_cache_fallback(home),
            "playwright" => platform::go_cache_fallback(home)
                .parent()
                .is_some_and(|d| p == &d.join("ms-playwright")),
            _ => false,
        };
        let label = match row.provider {
            "cargo" => "Rust Cargo Cache",
            "go" => "Go Cache",
            "macos" if p.ends_with("DerivedData") => "Xcode DerivedData",
            "macos" if p.ends_with("CocoaPods") => "CocoaPods Cache",
            "macos" => "Homebrew Cache",
            "npm" => "npm Cache",
            "pnpm" => "pnpm Store",
            "yarn" => "Yarn Cache",
            "pip" => "pip Cache",
            "uv" => "uv Cache",
            "bun" => "Bun Cache",
            s => s,
        };
        if approved
            && row.complete
            && row.warnings.is_empty()
            && p.starts_with(home)
            && guard.is_none_or(|check| check(p).is_ok())
            && p.symlink_metadata().is_ok_and(|m| !platform::link(&m))
            && p.canonicalize().is_ok_and(|v| {
                home.canonicalize()
                    .is_ok_and(|h| v == h.join(p.strip_prefix(home).unwrap()))
            })
        {
            let children = if let Some(buckets) = measured {
                Some(
                    buckets[index]
                        .iter()
                        .map(|(p, b)| (p.clone(), Some(b)))
                        .collect::<Vec<_>>(),
                )
            } else {
                fs::read_dir(p)
                    .and_then(|dir| {
                        dir.map(|e| Ok((e?.path(), None)))
                            .collect::<std::io::Result<Vec<_>>>()
                    })
                    .ok()
            };
            if let Some(mut children) = children {
                children.sort_by(|a, b| a.0.cmp(&b.0));
                let empty = children.is_empty();
                for (path, bucket) in children {
                    let snapshot = Snapshot::capture_inner(
                        &path,
                        p,
                        row.provider,
                        guard,
                        bucket.map_or(&[], |b| b.paths.as_slice()),
                    )
                    .map_err(|e| e.to_string());
                    plan.targets.push(Target {
                        wsl_row,
                        label: format!("{label} / {}", path.file_name().unwrap().to_string_lossy()),
                        category,
                        size: bucket.map_or(0, |b| b.bytes),
                        action: crate::Action::Project(path),
                        snapshot,
                    });
                }
                if !empty || measured.is_none() {
                    continue;
                }
            }
        }
        plan.targets.push(Target {
            wsl_row,
            label: format!(
                "{label} / {}",
                p.file_name().unwrap_or_default().to_string_lossy()
            ),
            category,
            size: row.bytes.unwrap_or_default(),
            action: crate::Action::Project(p.clone()),
            snapshot: Err(format!(
                "{} — incomplete or unverified cache scope",
                row.evidence
            )),
        });
    }
}
pub(crate) fn finish(plan: &mut Plan, projects: &[ScanConfig]) {
    let mut paths = vec![];
    for (i, t) in plan.targets.iter_mut().enumerate() {
        if let Ok(s) = &t.snapshot {
            if t.wsl_row.is_none() {
                t.size = s.entries.values().filter(|v| !v.dir).map(|v| v.len).sum();
            }
            paths.push((s.path.clone(), i));
        }
    }
    paths.sort();
    for pair in paths.windows(2) {
        if pair[1].0.starts_with(&pair[0].0) {
            for (_, i) in pair {
                plan.targets[*i].snapshot = Err("overlapping scopes".into())
            }
        }
    }
    for (path, i) in paths {
        if projects
            .iter()
            .flat_map(|c| &c.excludes)
            .filter_map(|v| v.canonicalize().ok())
            .any(|v| v.starts_with(&path) || path.starts_with(v))
        {
            plan.targets[i].snapshot = Err("pinned path".into())
        }
    }
}

fn npm_blob(p: &Path) -> bool {
    let Some(s) = p.to_str() else { return false };
    let parts = s.split(std::path::MAIN_SEPARATOR).collect::<Vec<_>>();
    let hex = |v: &str, n: usize| v.len() == n && v.bytes().all(|b| b.is_ascii_hexdigit());
    match parts.as_slice() {
        ["content-v2", "sha512", a, b, c] => hex(a, 2) && hex(b, 2) && hex(c, 124),
        ["index-v5", a, b, c] => hex(a, 2) && hex(b, 2) && hex(c, 60),
        _ => false,
    }
}
#[cfg(target_os = "linux")]
pub(crate) fn mount_id(p: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(p.as_os_str().as_bytes())?;
    let mut st = std::mem::MaybeUninit::<libc::statx>::uninit();
    // SAFETY: statx writes the entire output on success. Bind mounts can share st_dev.
    let stat = unsafe {
        if libc::syscall(
            libc::SYS_statx,
            libc::AT_FDCWD,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            st.as_mut_ptr(),
        ) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        st.assume_init()
    };
    require(stat.stx_mask & libc::STATX_MNT_ID != 0)?;
    Ok(stat.stx_mnt_id)
}

/// Returns `true` if `path` matches, is a descendant of, or contains any entry in
/// `pins` or `excludes`, comparing both raw and canonicalized paths without lossy
/// UTF-8 conversion.
#[must_use]
pub fn is_pinned_or_excluded(path: &Path, pins: &[PathBuf], excludes: &[PathBuf]) -> bool {
    let target_canon = path.canonicalize().ok();
    pins.iter().chain(excludes.iter()).any(|rule| {
        let rule_canon = rule.canonicalize().ok();
        let target_candidates = [Some(path), target_canon.as_deref()];
        let rule_candidates = [Some(rule.as_path()), rule_canon.as_deref()];
        for target_cand in target_candidates.into_iter().flatten() {
            for rule_cand in rule_candidates.into_iter().flatten() {
                if platform::path_starts_with_os(target_cand, rule_cand)
                    || platform::path_starts_with_os(rule_cand, target_cand)
                {
                    return true;
                }
            }
        }
        false
    })
}

impl Plan {
    pub fn with_exclusions(mut self, excludes: &[PathBuf]) -> Self {
        for t in &mut self.targets {
            if let Some(p) = t.path() {
                if is_pinned_or_excluded(p, &[], excludes) {
                    t.snapshot = Err("pinned path".into())
                }
            }
        }
        self
    }
}
