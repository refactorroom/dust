//! Read Git's own worktree registry and check both ends of the checkout link.
use super::{platform, policy, text};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn command(cwd: &Path, args: &[&str]) -> Result<(bool, String), String> {
    command_with_input(cwd, args, None)
}

fn command_with_input(
    cwd: &Path,
    args: &[&str],
    input: Option<String>,
) -> Result<(bool, String), String> {
    let exe = platform::resolve_command_path("git")
        .filter(|p| p.is_absolute())
        .ok_or("Git is unavailable")?;
    let mut cmd = Command::new(exe);
    // Never inherit a caller's redirected index, Git directory or pathspec rules.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    if matches!(args[0], "ls-files" | "ls-tree") {
        cmd.env("GIT_LITERAL_PATHSPECS", "1");
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(cwd)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Git unavailable: {e}"))?;
    let writer = input.map(|input| {
        use std::io::Write;
        let mut pipe = child.stdin.take().expect("piped Git input");
        thread::spawn(move || pipe.write_all(input.as_bytes()))
    });
    let pipe = child.stdout.take().ok_or("Cannot read Git output")?;
    let reader = thread::spawn(move || {
        let mut data = Vec::new();
        pipe.take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map(|_| data)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Git timed out. Rescan to check the current state.".into());
        }
        thread::sleep(Duration::from_millis(4));
    };
    if let Some(handle) = writer {
        handle
            .join()
            .map_err(|_| "Cannot supply Git input")?
            .map_err(|e| e.to_string())?;
    }
    let bytes = reader
        .join()
        .map_err(|_| "Cannot read Git output")?
        .map_err(|e| e.to_string())?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Git output exceeds the inspection limit".into());
    }
    let data = String::from_utf8(bytes).map_err(|_| "Unsupported Git filename encoding")?;
    if !status.success()
        && !(status.code() == Some(1) && matches!(args[0], "merge-base" | "config"))
    {
        return Err(format!(
            "Git {} refused or could not verify this checkout ({status})",
            args[0]
        ));
    }
    Ok((status.success(), data))
}

pub(super) fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    command(cwd, args).map(|(_, s)| s.trim_end_matches('\n').to_owned())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub locked: bool,
    pub stale: bool,
}
pub(super) fn registry(cwd: &Path) -> Result<Vec<Entry>, String> {
    let raw = git(cwd, &["worktree", "list", "--porcelain", "-z"])?;
    let mut list = Vec::new();
    for record in raw.split("\0\0").filter(|s| !s.is_empty()) {
        let mut fields = record.split('\0');
        let name = fields
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .ok_or("Malformed Git registry")?;
        let mut item = Entry {
            path: PathBuf::from(name),
            head: String::new(),
            branch: None,
            locked: false,
            stale: false,
        };
        for field in fields {
            if let Some(head) = field.strip_prefix("HEAD ") {
                item.head = head.into();
            } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                item.branch = Some(branch.into());
            } else if field == "locked" || field.starts_with("locked ") {
                item.locked = true;
            } else if field == "prunable" || field.starts_with("prunable ") {
                item.stale = true;
            } else if !matches!(field, "detached" | "bare" | "") {
                return Err("Unrecognized Git registry state".into());
            }
        }
        list.push(item)
    }
    if list.is_empty() {
        return Err("Missing Git registry".into());
    }
    Ok(list)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub entry: Entry,
    pub repo: PathBuf,
    pub admin: PathBuf,
    pub checkout_id: (u64, u64),
    ids: Vec<(u64, u64)>,
    markers: Vec<policy::Stamp>,
}

fn file(path: &Path) -> Result<String, String> {
    let stamp = policy::stamp(path).map_err(|e| e.to_string())?;
    if stamp.dir || stamp.len > 16384 {
        return Err("Invalid worktree metadata".into());
    }
    fs::read_to_string(path)
        .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|e| e.to_string())
}

impl Identity {
    pub fn read(path: &Path) -> Result<Self, String> {
        let marker = path.join(".git");
        if marker.is_dir() {
            return Err("Main worktrees cannot be cleaned here".into());
        }
        let link = file(&marker)?;
        let target = link.strip_prefix("gitdir: ").ok_or("Invalid .git file")?;
        let dir = path.join(target);
        if !platform::local_path(&dir) {
            return Err("Nonlocal Git directory".into());
        }
        let admin =
            platform::normalize_for_comparison(&dir.canonicalize().map_err(|e| e.to_string())?);
        let worktrees = admin
            .parent()
            .filter(|p| p.ends_with("worktrees"))
            .ok_or("Not a linked worktree")?;
        let common = worktrees
            .parent()
            .filter(|p| p.ends_with(".git"))
            .ok_or("Unsupported repository layout")?;
        let repo = common.parent().ok_or("No owning repository")?.to_owned();
        platform::validate_root(&repo)?;
        text(&repo)?;
        if !policy::stamp(&repo).is_ok_and(|s| s.dir) || platform::is_blocked_path(&repo) {
            return Err("Missing or unowned main repository".into());
        }
        if repo.starts_with(path)
            || path.starts_with(common)
            || !policy::stamp(common).is_ok_and(|s| s.dir)
        {
            return Err("Overlapping or unowned Git storage".into());
        }
        let back = admin.join("gitdir");
        let common_link = admin.join("commondir");
        let points_to = |f: &Path, dest: &Path| -> Result<(), String> {
            let raw = admin.join(file(f)?);
            if !platform::local_path(&raw)
                || !raw
                    .canonicalize()
                    .is_ok_and(|p| platform::normalize_for_comparison(&p) == dest)
            {
                return Err("Git registration does not match this checkout".into());
            }
            Ok(())
        };
        points_to(&back, &marker)?;
        points_to(&common_link, common)?;
        let mut entries = registry(&repo)?.into_iter();
        if entries.next().is_none_or(|e| e.path != repo) {
            return Err("Cannot verify the main worktree".into());
        }
        let mut matching = entries.filter(|e| e.path == path);
        let entry = matching.next().ok_or("Unregistered checkout")?;
        if matching.next().is_some()
            || entry.stale
            || entry.head.is_empty()
            || entry.head.chars().all(|c| c == '0')
        {
            return Err("Missing, unborn or ambiguous registration".into());
        }
        if git(path, &["rev-parse", "--verify", "HEAD"])? != entry.head
            || Path::new(&git(path, &["rev-parse", "--show-toplevel"])?) != path
            || Path::new(&git(path, &["rev-parse", "--absolute-git-dir"])?) != admin
        {
            return Err("Checkout identity changed".into());
        }
        let mut ids = policy::parents(path).map_err(|e| e.to_string())?;
        let checkout_id = policy::stamp(path).map_err(|e| e.to_string())?.id;
        for dir in [admin.as_path(), common] {
            ids.push(policy::stamp(dir).map_err(|e| e.to_string())?.id);
        }
        let markers = [
            marker,
            back,
            common_link,
            admin.join("HEAD"),
            admin.join("index"),
        ]
        .iter()
        .map(|p| policy::stamp(p))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
        Ok(Self {
            entry,
            repo,
            admin,
            checkout_id,
            ids,
            markers,
        })
    }
    pub fn available(&self) -> Result<(), String> {
        if self.entry.locked {
            return Err("Worktree is locked".into());
        }
        for flag in [
            "locked",
            "index.lock",
            "HEAD.lock",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_START",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
        ] {
            if self
                .admin
                .join(flag)
                .try_exists()
                .map_err(|e| e.to_string())?
            {
                return Err(format!("Git operation or lock present ({flag})"));
            }
        }
        Ok(())
    }
    pub fn bases(&self) -> Result<Vec<String>, String> {
        Ok(git(
            &self.repo,
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=2)",
                "refs/heads/",
            ],
        )?
        .lines()
        .filter(|s| Some(*s) != self.entry.branch.as_deref() && !s.is_empty())
        .map(str::to_owned)
        .collect())
    }
    pub fn compare(&self, base: &str) -> Result<(String, bool), String> {
        if !self.bases()?.iter().any(|b| b == base) {
            return Err("Select a different existing local base branch".into());
        }
        if git(&self.repo, &["rev-parse", "--is-shallow-repository"])? != "false"
            || self.repo.join(".git/info/grafts").exists()
        {
            return Err("Incomplete or rewritten history".into());
        }
        let commit = git(
            &self.repo,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{base}^{{commit}}"),
            ],
        )?;
        let (merged, _) = command(
            &self.repo,
            &["merge-base", "--is-ancestor", &self.entry.head, &commit],
        )?;
        Ok((commit, !merged))
    }
    pub fn artifact(&self, path: &Path) -> Result<(), String> {
        let rel = text(
            path.strip_prefix(&self.entry.path)
                .map_err(|e| e.to_string())?,
        )?;
        #[cfg(windows)]
        let rel = &rel.replace('\\', "/");
        // Also reject files staged for deletion but still present on disk.
        if !git(&self.entry.path, &["ls-files", "-z", "--", rel])?.is_empty()
            || !git(&self.entry.path, &["ls-tree", "-z", "HEAD", "--", rel])?.is_empty()
        {
            return Err("Contains Git-tracked files".into());
        }
        // An ignore rule is supplemental evidence, never a deletion grant.
        if git(
            &self.entry.path,
            &["check-ignore", "--", &format!("./{rel}")],
        )
        .is_err()
            || !git(
                &self.entry.path,
                &[
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    rel,
                ],
            )?
            .is_empty()
        {
            return Err("Artifact or its contents are not verifiably ignored by Git".into());
        }
        Ok(())
    }
    pub fn clean(&self) -> Result<(), String> {
        let path = &self.entry.path;
        let branch = self
            .entry
            .branch
            .as_ref()
            .ok_or("Detached HEAD is protected")?;
        if git(path, &["symbolic-ref", "HEAD"])? != format!("refs/heads/{branch}")
            || git(
                &self.repo,
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            )? != self.entry.head
        {
            return Err("Local branch does not match the checkout".into());
        }
        // A globally installed LFS driver is common. Only block external
        // conversions when an attribute could actually select one here.
        if command(
            path,
            &[
                "config",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(clean|process)$",
            ],
        )?
        .0
        {
            let tracked = git(path, &["ls-files", "-z"])?;
            let (_, attrs) = command_with_input(
                path,
                &["check-attr", "-z", "--stdin", "filter"],
                Some(tracked),
            )?;
            if attrs
                .split_terminator('\0')
                .skip(2)
                .step_by(3)
                .any(|a| !matches!(a, "unspecified" | "unset"))
            {
                return Err("Cannot verify tracked files using external Git filters".into());
            }
        }
        let index = git(path, &["ls-files", "-v", "--stage", "-z"])?;
        if index
            .split_terminator('\0')
            .any(|f| !f.starts_with("H ") || f.starts_with("H 160000"))
        {
            return Err("Submodules or unsupported index flags".into());
        }
        let status = git(
            path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored",
                "--ignore-submodules=none",
            ],
        )?;
        if !status.is_empty() {
            return Err(if status.split('\0').any(|s| s.starts_with("!! ")) {
                "Ignored files remain. Review artifacts separately and preserve local files."
            } else {
                "Local changes or untracked files remain"
            }
            .into());
        }
        Ok(())
    }
    pub fn remove(&self) -> Result<(), String> {
        let mut rest = registry(&self.repo)?;
        let index = rest
            .iter()
            .position(|e| e == &self.entry)
            .ok_or("Worktree registration changed")?;
        if index == 0 {
            return Err("Main worktree".into());
        }
        rest.remove(index);
        let parent = policy::parents(&self.entry.path).map_err(|e| e.to_string())?;
        git(
            &self.repo,
            &["worktree", "remove", "--", text(&self.entry.path)?],
        )?;
        let branch = self.entry.branch.as_deref().ok_or("Detached checkout")?;
        if !matches!(self.entry.path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            || registry(&self.repo)? != rest
            || policy::parents(&self.entry.path).map_err(|e| e.to_string())? != parent
            || self.admin.try_exists().map_err(|e| e.to_string())?
            || git(
                &self.repo,
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            )? != self.entry.head
        {
            return Err("Removal outcome uncertain. Check the registration and branch.".into());
        }
        Ok(())
    }
}
