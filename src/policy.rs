use crate::{
    measure::identity, platform, Caches, CleanCategory, Plan, ScanConfig, ScanRequest, Target,
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Id = (u64, u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    pub id: Id,
    pub dir: bool,
    pub len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Snapshot {
    pub path: PathBuf,
    root: PathBuf,
    pub provider: &'static str,
    pub evidence: String,
    pub ancestors: Vec<Id>,
    manifest: Option<Stamp>,
    pub entries: BTreeMap<PathBuf, Stamp>,
    risk: Recovery,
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
    let m = p.symlink_metadata()?;
    require(!platform::link(&m) && (m.is_dir() || m.is_file()))?;
    if !owned(p, &m) {
        return Err(std::io::Error::other(
            "cannot verify current user ownership",
        ));
    }
    Ok(Stamp {
        id: identity(p, &m)?,
        dir: m.is_dir(),
        len: m.len(),
        modified: m.modified()?,
        created: m.created().ok(),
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
    pub fn project(path: &Path, root: &Path, excludes: &[PathBuf]) -> Result<Self, String> {
        let snap = Self::capture(path, root, "projects").map_err(|e| e.to_string())?;
        if excludes
            .iter()
            .filter_map(|v| v.canonicalize().ok())
            .any(|v| v.starts_with(&snap.path) || snap.path.starts_with(v))
        {
            return Err("pinned path".into());
        }
        Ok(snap)
    }
    #[cfg(unix)]
    pub fn matches_tree(&self, base: &Path) -> bool {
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
            if !stamp(e.path()).is_ok_and(|m| &m == expected) {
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
    pub fn valid(&self) -> bool {
        Self::capture(&self.path, &self.root, self.provider).is_ok_and(|s| s == *self)
    }
    fn capture(path: &Path, root: &Path, provider: &'static str) -> std::io::Result<Self> {
        use Recovery::*;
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
        let mut manifest = None;
        let (mut risk, evidence) = if provider == "projects" {
            let (file, risk) = match name.as_ref() {
                "target" => ("Cargo.toml", Rebuildable),
                "node_modules" => ("package.json", Expensive),
                ".next" | ".nuxt" | ".turbo" | ".parcel-cache" => ("package.json", Expensive),
                "__pycache__" => ("pyproject.toml", Rebuildable),
                _ => {
                    return Err(std::io::Error::other(
                        "unverified or user-managed build directory",
                    ))
                }
            };
            let m = stamp(&parent.join(file))?;
            require(!m.dir && m.len > 0)?;
            manifest = Some(m);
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
        for entry in walkdir::WalkDir::new(&path)
            .follow_root_links(false)
            .same_file_system(true)
        {
            let entry = entry?;
            let p = entry.path();
            let m = stamp(p)?;
            #[cfg(target_os = "linux")]
            require(mount_id(p)? == mount)?;
            require(m.id.0 == parent_id.0 && (entry.depth() != 0 || m.dir))?;
            let n = entry
                .file_name()
                .to_str()
                .ok_or_else(|| std::io::Error::other("ambiguous filename"))?
                .to_lowercase();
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
            } else if risk != Sensitive && !m.dir {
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
            entries,
            risk,
        })
    }
}
impl Target {
    pub fn recovery(&self) -> Recovery {
        self.snapshot.as_ref().map_or(Recovery::Unknown, |s| s.risk)
    }
    pub fn selectable(&self) -> bool {
        !matches!(self.recovery(), Recovery::Unknown | Recovery::Sensitive)
    }
    pub fn selected(&self) -> bool {
        self.recovery() == Recovery::Rebuildable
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
pub(crate) fn globals(plan: &mut Plan, c: Caches) {
    use CleanCategory::*;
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
    let report = Plan::inspect(&req, &false.into());
    for w in report.warnings {
        plan.skipped
            .push(crate::cleaners::skipped_result("Discovery", System, &w))
    }
    for row in report.rows {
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
            "go" => p == &platform::go_cache_fallback(&home),
            "npm" => p == &platform::npm_cache_fallback(&home),
            "playwright" => platform::go_cache_fallback(&home)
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
            && p.starts_with(&home)
            && p.symlink_metadata().is_ok_and(|m| !platform::link(&m))
            && p.canonicalize().is_ok_and(|v| {
                home.canonicalize()
                    .is_ok_and(|h| v == h.join(p.strip_prefix(&home).unwrap()))
            })
        {
            if let Ok(children) =
                fs::read_dir(p).and_then(|dir| dir.collect::<std::io::Result<Vec<_>>>())
            {
                let mut children = children;
                children.sort_by_key(|e| e.file_name());
                for child in children {
                    let path = child.path();
                    let snapshot =
                        Snapshot::capture(&path, p, row.provider).map_err(|e| e.to_string());
                    plan.targets.push(Target {
                        label: format!("{label} / {}", child.file_name().to_string_lossy()),
                        category,
                        size: 0,
                        action: crate::Action::Project(path),
                        snapshot,
                    });
                }
                continue;
            }
        }
        plan.targets.push(Target {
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
            t.size = s.entries.values().filter(|v| !v.dir).map(|v| v.len).sum();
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
fn mount_id(p: &Path) -> std::io::Result<u64> {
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

impl Plan {
    pub fn with_exclusions(mut self, excludes: &[PathBuf]) -> Self {
        for t in &mut self.targets {
            if let Some(p) = t.path() {
                if excludes.iter().any(|v| {
                    let excluded = v.canonicalize().unwrap_or_else(|_| v.clone());
                    p.starts_with(&excluded) || excluded.starts_with(p)
                }) {
                    t.snapshot = Err("pinned path".into())
                }
            }
        }
        self
    }
}
