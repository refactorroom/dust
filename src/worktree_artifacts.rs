//! Filesystem checks for Trash-only worktree actions. Repository identity, Git
//! state, exclusions and consent belong to the worktree review, not this layer.
use crate::{
    measure::identity,
    platform,
    policy::{stamp, Recovery, Snapshot},
};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs::{File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// A discovery hint only. Custom directories also need Cargo metadata, an
/// owning package fingerprint and the usual whole-tree and Git checks.
pub(crate) fn custom_cargo_name(name: &str) -> bool {
    name.strip_suffix("-target").is_some_and(|label| {
        label
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

/// Called after checking each parent for links and nested repositories. Never
/// skip a nearer unreadable or invalid manifest in favor of an outer package.
pub(crate) fn cargo_manifest(parent: &Path, checkout: &Path) -> io::Result<PathBuf> {
    for dir in parent
        .ancestors()
        .take_while(|dir| dir.starts_with(checkout))
    {
        let manifest = dir.join("Cargo.toml");
        match manifest.symlink_metadata() {
            Ok(_) => return Ok(manifest),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other(
        "no owning Cargo.toml inside this checkout",
    ))
}

/// Ordinary project cleanup cannot verify the state or locks of linked
/// checkouts. Treat ambiguous Git pointers (including stale ones) conservatively.
/// Never follow a gitfile to a location outside the user's selected scope.
pub(crate) fn check_legacy_scope(parent: &Path) -> io::Result<()> {
    if parent.to_string_lossy().chars().any(char::is_control) {
        return Err(io::Error::other(
            "unsupported control character in project path",
        ));
    }
    for dir in parent.ancestors() {
        let git = dir.join(".git");
        match git.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_dir() && !platform::link(&meta) => {
                if matches!(git.join("commondir").symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
                {
                    continue;
                }
            }
            _ => {}
        }
        return Err(io::Error::other(
            "Linked worktree or uncertain Git boundary. Use Worktree Cleaner.",
        ));
    }
    Ok(())
}

pub(crate) fn verify(path: &Path, checkout: &Path) -> Result<Snapshot, String> {
    platform::validate_root(checkout)?;
    platform::validate_root(path)?;
    if path
        .to_str()
        .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("unsupported worktree artifact path".into());
    }
    let parent = path.parent().ok_or("missing project directory")?;
    let relative = parent
        .strip_prefix(checkout)
        .map_err(|_| "outside checkout")?;
    let owner = stamp(checkout).map_err(|_| "cannot verify checkout ownership")?;
    let mut directory = checkout.to_owned();
    #[cfg(target_os = "linux")]
    let mount = crate::policy::mount_id(checkout).map_err(|e| e.to_string())?;
    for part in relative.components() {
        directory.push(part);
        let entry = stamp(&directory).map_err(|_| "unsafe link or unknown project ownership")?;
        if !entry.dir
            || entry.id.0 != owner.id.0
            || !matches!(directory.join(".git").symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err("nested repository or filesystem boundary".into());
        }
        #[cfg(target_os = "linux")]
        if crate::policy::mount_id(&directory).map_err(|e| e.to_string())? != mount {
            return Err("mount boundary inside checkout".into());
        }
    }
    let snapshot = Snapshot::worktree(path, checkout)?;
    if snapshot.risk() == Recovery::Sensitive {
        return Err("sensitive files or nested repository in artifact".into());
    }
    if !snapshot.selectable() {
        return Err("unknown artifact contents".into());
    }
    for (rel, entry) in &snapshot.entries {
        if rel.as_os_str().is_empty() {
            continue;
        }
        let name = file_name(rel)?.to_ascii_lowercase();
        if entry.dir
            && (matches!(name.as_str(), ".venv" | "venv")
                || (name == "node_modules" && !snapshot.path.ends_with("node_modules")))
        {
            return Err("nested dependency installation in build output".into());
        }
        if matches!(
            name.as_str(),
            ".gitmodules"
                | ".gnupg"
                | "id_ed25519"
                | "id_ecdsa"
                | "id_dsa"
                | "secrets.json"
                | "credentials.json"
                | ".pypirc"
                | ".yarnrc.yml"
                | ".npmrc"
                | ".envrc"
        ) || matches!(
            extension(&name),
            "p12" | "pfx" | "jks" | "kdbx" | "sqlite" | "sqlite3" | "sql" | "db" | "bak"
        ) {
            return Err("possible credential, database or backup in artifact".into());
        }
    }
    match file_name(&snapshot.path)? {
        "target" => cargo(&snapshot, false)?,
        name if custom_cargo_name(name) => cargo(&snapshot, true)?,
        ".next" => framework(&snapshot, "next")?,
        ".nuxt" => framework(&snapshot, "nuxt")?,
        "node_modules" => npm(&snapshot)?,
        _ => return Err("unsupported worktree artifact".into()),
    }
    Ok(snapshot)
}

fn file_name(path: &Path) -> Result<&str, &'static str> {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|name| !name.chars().any(char::is_control))
        .ok_or("unsupported artifact path")
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, e)| e)
}

// Only inspect recognized local metadata. Avoid following a replaced leaf or
// trying to read a named pipe. Do not invoke package managers or project code.
fn open_file(path: &Path) -> Result<File, &'static str> {
    let expected = stamp(path).map_err(|_| "missing or unsafe build metadata")?;
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let f = opts.open(path).map_err(|_| "unreadable build metadata")?;
    let meta = f.metadata().map_err(|_| "unreadable build metadata")?;
    if !meta.is_file() || platform::link(&meta) || identity(path, &meta).ok() != Some(expected.id) {
        return Err("unsafe or changed build metadata");
    }
    Ok(f)
}

fn metadata(path: &Path) -> Result<String, &'static str> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut text = String::new();
    open_file(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| "unreadable build metadata")?;
    if text.len() as u64 > LIMIT {
        return Err("build metadata exceeds review limit");
    }
    Ok(text)
}

fn json(path: &Path) -> Result<Value, &'static str> {
    serde_json::from_str::<Value>(&metadata(path)?)
        .ok()
        .filter(Value::is_object)
        .ok_or("invalid JSON metadata")
}

fn cargo_hash(hash: &str) -> bool {
    hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

// Cargo may have built inside a container with different absolute paths. Match
// the package in Cargo's fingerprint layout without following paths in .d files.
fn package_fingerprint(s: &Snapshot, package: &str) -> bool {
    s.entries.iter().any(|(rel, entry)| {
        if entry.dir || rel.extension().is_none_or(|ext| ext != "json") {
            return false;
        }
        let Some(parent) = rel.parent() else {
            return false;
        };
        let parts: Vec<_> = parent.iter().filter_map(|s| s.to_str()).collect();
        let hash = match parts.as_slice() {
            ["debug" | "release", "build", name, hash, "fingerprint"] if *name == package => *hash,
            ["debug" | "release", ".fingerprint", dir] => {
                let Some((name, hash)) = dir.rsplit_once('-') else {
                    return false;
                };
                if name != package {
                    return false;
                }
                hash
            }
            _ => return false,
        };
        cargo_hash(hash)
            && s.entries
                .get(&parent.join("invoked.timestamp"))
                .is_some_and(|m| !m.dir)
            && s.entries
                .get(&rel.with_extension(""))
                .is_some_and(|m| !m.dir)
            && json(&s.path.join(rel)).is_ok_and(|info| {
                ["rustc", "target", "profile"]
                    .iter()
                    .all(|key| info[*key].is_u64())
            })
    })
}

fn custom_cargo_checks(s: &Snapshot, manifest: &toml::Table) -> Result<(), String> {
    let package = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or("custom Cargo output requires a named package")?;
    if !package_fingerprint(s, package) {
        return Err("no Cargo fingerprint matching the owning package".into());
    }
    // Rust hard-links final binaries to the corresponding compiler output.
    // Permit those pairs, but reject files sharing storage outside this review.
    let mut counts = HashMap::new();
    for (file, entry) in s.entries.iter().filter(|(_, m)| !m.dir) {
        // Generated source is only expected in an actual Cargo build unit.
        // A generic "build/anything/out/" is not evidence of one.
        let mut parts = file.iter().skip(1);
        let section = parts.next().and_then(|p| p.to_str());
        if section == Some("build") {
            let unit = parts.next().and_then(|p| p.to_str()).unwrap_or_default();
            let next = parts.next().and_then(|p| p.to_str()).unwrap_or_default();
            if !cargo_hash(next) && !unit.rsplit_once('-').is_some_and(|(_, h)| cargo_hash(h)) {
                return Err(format!("unrecognized Cargo build unit {file:?}"));
            }
        } else if file.components().count() == 2
            && !matches!(
                section,
                Some(".cargo-lock" | ".cargo-artifact-lock" | ".cargo-build-lock")
            )
            && !s.entries.contains_key(&file.with_extension("d"))
        {
            return Err(format!("missing Cargo dependency record for {file:?}"));
        }
        *counts.entry(entry.id).or_insert(0u64) += 1;
    }
    if s.entries
        .values()
        .any(|m| !m.dir && counts[&m.id] != m.links)
    {
        return Err("Cargo output has a hard link outside the reviewed directory".into());
    }
    Ok(())
}

fn cargo(s: &Snapshot, custom: bool) -> Result<(), String> {
    let manifest: toml::Table = metadata(s.manifest_path().ok_or("missing Cargo.toml")?)?
        .parse()
        .map_err(|_| "invalid Cargo.toml")?;
    if !manifest.get("workspace").is_some_and(toml::Value::is_table)
        && !manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .is_some_and(|s| !s.is_empty())
    {
        return Err("missing Cargo package or workspace".into());
    }
    let marker = (s.entries.contains_key(Path::new("CACHEDIR.TAG"))
        && metadata(&s.path.join("CACHEDIR.TAG"))?
            .starts_with("Signature: 8a477f597d28d172789f06886806bc55"))
        || (s.entries.contains_key(Path::new(".rustc_info.json"))
            && json(&s.path.join(".rustc_info.json"))?["rustc_fingerprint"].is_number());
    if !marker {
        return Err("missing Cargo cache signature or compiler fingerprint".into());
    }
    let mut output = false;
    for (relative, m) in &s.entries {
        if relative.as_os_str().is_empty()
            || (m.dir && relative == Path::new("tmp"))
            || (!m.dir && matches!(relative.to_str(), Some(".rustc_info.json" | "CACHEDIR.TAG")))
        {
            continue;
        }
        let mut parts = relative.iter();
        let profile = parts.next().unwrap();
        let lock = Path::new(profile).join(".cargo-lock");
        if !matches!(profile.to_str(), Some("debug" | "release")) || !s.entries.contains_key(&lock)
        {
            return Err("unknown Cargo profile or missing profile lock".into());
        }
        if relative.components().count() == 2
            && matches!(
                file_name(relative)?,
                ".cargo-lock" | ".cargo-artifact-lock" | ".cargo-build-lock"
            )
        {
            if m.len != 0 {
                return Err("unexpected Cargo lock contents".into());
            }
            let file = open_file(&s.path.join(relative))?;
            fs2::FileExt::try_lock_shared(&file)
                .map_err(|_| "Cargo profile is busy or cannot be checked")?;
            continue;
        }
        let Some(subdir) = parts.next() else { continue };
        let nested = parts.next().is_some();
        let name = file_name(relative)?;
        let ext = extension(name);
        let section = subdir.to_str();
        let parent = relative.parent().unwrap();
        let product = matches!(
            ext,
            "rlib" | "rmeta" | "a" | "dylib" | "so" | "dll" | "lib" | "pdb" | "o" | "obj"
        ) || (matches!(ext, "" | "exe")
            && s.entries.contains_key(&relative.with_extension("d")));
        let known = if m.dir {
            matches!(
                section,
                Some(".fingerprint" | "incremental" | "build" | "deps" | "examples")
            )
        } else if section == Some(".fingerprint")
            || (section == Some("build") && parent.ends_with("fingerprint"))
        {
            name == "invoked.timestamp"
                || [
                    "lib-",
                    "bin-",
                    "dep-",
                    "test-",
                    "example-",
                    "output-",
                    "build-script-",
                    "run-build-script-",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                    && matches!(ext, "" | "json")
        } else if section == Some("incremental") {
            matches!(ext, "o" | "obj" | "lock" | "rmeta" | "bc")
                || matches!(
                    name,
                    "dep-graph.bin"
                        | "dep-graph.part.bin"
                        | "query-cache.bin"
                        | "work-products.bin"
                )
        } else if section == Some("build") {
            output |= product && parent.ends_with("out");
            matches!(
                name,
                "invoked.timestamp"
                    | "output"
                    | "stdout"
                    | "root-output"
                    | "stderr"
                    | "build-script-build"
                    | "build-script-build.exe"
            ) || (parent.ends_with("out") && (product || matches!(ext, "rs" | "h" | "expr")))
                || ext == "d"
                || (name.starts_with("build_script_build-") && product)
        } else if !nested || matches!(section, Some("deps" | "examples")) {
            output |= product;
            product || ext == "d"
        } else {
            false
        };
        if !known {
            return Err(format!("unrecognized Cargo output {relative:?}"));
        }
    }
    if !output {
        return Err("missing verified Cargo build output".into());
    }
    if custom {
        custom_cargo_checks(s, &manifest)?;
    }
    Ok(())
}

fn framework(s: &Snapshot, framework: &str) -> Result<(), String> {
    let manifest = json(&s.path.parent().unwrap().join("package.json"))?;
    if !["dependencies", "devDependencies"]
        .iter()
        .any(|kind| manifest[*kind][framework].is_string())
    {
        return Err(format!("package.json does not declare {framework}"));
    }
    let next = framework == "next";
    let marker = if next {
        "build-manifest.json"
    } else {
        "nuxt.json"
    };
    let data = json(&s.path.join(marker))?;
    let valid = if next {
        data["pages"].is_object() || data["rootMainFiles"].is_array()
    } else {
        data["versions"]["nuxt"].is_string() || data["nuxtVersion"].is_string()
    };
    if !valid {
        return Err(format!("unrecognized {framework} metadata"));
    }
    let mut output = false;
    for (rel, m) in &s.entries {
        if rel.as_os_str().is_empty() {
            continue;
        }
        let name = file_name(rel)?;
        if matches!(name, "lock" | ".lock") {
            return Err(format!("{framework} build lock present"));
        }
        let ext = extension(name);
        let top = rel
            .iter()
            .next()
            .and_then(|part| part.to_str())
            .ok_or("unsupported output name")?;
        let generated = matches!(
            ext,
            "js" | "mjs"
                | "cjs"
                | "json"
                | "map"
                | "css"
                | "html"
                | "rsc"
                | "meta"
                | "body"
                | "wasm"
        ) || name.ends_with(".d.ts")
            || (top == "types" && ext == "ts");
        let known = if !m.dir && rel.components().count() == 1 {
            if next {
                matches!(
                    name,
                    "BUILD_ID"
                        | "trace"
                        | "trace-build"
                        | "package.json"
                        | "required-server-files.json"
                        | "required-server-files.js"
                        | "export-marker.json"
                        | "next-server.js.nft.json"
                        | "next-minimal-server.js.nft.json"
                        | "app-path-routes-manifest.json"
                        | "next-server.js"
                        | "turbopack"
                ) || name.ends_with("-manifest.json")
                    || name.ends_with("-manifest.js")
            } else {
                output |= name == "nuxt.d.ts";
                name.ends_with(".d.ts")
                    || name.ends_with(".mjs")
                    || matches!(
                        name,
                        "nuxt.json"
                            | "nitro.json"
                            | "tsconfig.json"
                            | "tsconfig.app.json"
                            | "tsconfig.server.json"
                            | "tsconfig.node.json"
                            | "tsconfig.shared.json"
                    )
            }
        } else if next && top == "cache" {
            m.dir
                || matches!(
                    ext,
                    "pack" | "gz" | "br" | "old" | "tsbuildinfo" | "json" | "sst" | "meta"
                )
                || name == ".rscinfo"
        } else if (next && matches!(top, "server" | "static" | "diagnostics" | "types" | "build"))
            || (!next
                && matches!(
                    top,
                    "dist" | "types" | "schema" | "manifest" | "dev" | "components"
                ))
        {
            output |= !m.dir && generated;
            m.dir
                || generated
                || matches!(
                    ext,
                    "woff" | "woff2" | "ttf" | "svg" | "webp" | "png" | "jpg" | "ico"
                )
        } else {
            false
        };
        if !known {
            return Err(format!("unrecognized {framework} output {rel:?}"));
        }
    }
    if !output {
        return Err(format!("missing generated {framework} output"));
    }
    Ok(())
}

// A lock's integrity covers a package archive, not individual unpacked files.
// Require a matching local install record and reject evidence of later edits.
// This cannot establish byte-for-byte provenance before that record was written.
fn npm(s: &Snapshot) -> Result<(), String> {
    let project = s.path.parent().unwrap();
    let manifest = json(&project.join("package.json"))?;
    let lock = json(&project.join("package-lock.json"))?;
    let install_path = Path::new(".package-lock.json");
    let when = s
        .entries
        .get(install_path)
        .ok_or("missing npm installation record")?;
    if when.future_modified() {
        return Err("future npm installation timestamp".into());
    }
    let installed = json(&s.path.join(install_path))?;
    let packages = installed["packages"]
        .as_object()
        .ok_or("missing npm package records")?;
    let locked = lock["packages"]
        .as_object()
        .ok_or("unsupported npm lockfile")?;
    if packages.is_empty()
        || !matches!(lock["lockfileVersion"].as_u64(), Some(2 | 3))
        || installed["lockfileVersion"] != 3
    {
        return Err("unsupported or empty npm installation".into());
    }
    let root = locked.get("").ok_or("missing root npm lock entry")?;
    for kind in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ] {
        if manifest[kind] != root[kind] {
            return Err("npm declarations differ from the project lockfile".into());
        }
    }
    let mut found = BTreeSet::new();
    for (rel, entry) in &s.entries {
        if rel.as_os_str().is_empty() || rel == install_path {
            continue;
        }
        if entry.newer_than(when) {
            return Err(format!(
                "possible local edit after npm installation {rel:?}"
            ));
        }
        let name = file_name(rel)?;
        let base = Path::new("node_modules").join(rel);
        let modules = base
            .ancestors()
            .find(|p| p.ends_with("node_modules"))
            .unwrap();
        let mut parts = base.strip_prefix(modules).unwrap().iter();
        let Some(first) = parts.next() else {
            if entry.dir {
                continue;
            }
            return Err("unexpected npm file".into());
        };
        let mut pkg = modules.join(first);
        if first.to_str().is_some_and(|s| s.starts_with('@')) {
            let Some(scoped) = parts.next() else {
                if entry.dir {
                    continue;
                }
                return Err("unexpected npm scope file".into());
            };
            pkg.push(scoped);
        }
        let key = pkg
            .to_str()
            .ok_or("unsupported npm package name")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let record = packages.get(&key).ok_or("unlisted or linked dependency")?;
        if pkg == base {
            let verified = locked
                .get(&key)
                .ok_or("package missing from project lockfile")?;
            if !entry.dir
                || record["link"] == true
                || record["hasInstallScript"] == true
                || verified["link"] == true
                || verified["hasInstallScript"] == true
                || !record["version"].is_string()
                || !record["resolved"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("https://"))
                    .and_then(|s| s.split_once('/'))
                    .is_some_and(|(host, path)| {
                        !host.is_empty() && !host.contains('@') && !path.contains('?')
                    })
                || !record["integrity"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("sha512-"))
                    .and_then(|s| s.strip_suffix("=="))
                    .is_some_and(|s| {
                        s.len() == 86
                            && s.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
                    })
                || ["version", "resolved", "integrity"]
                    .iter()
                    .any(|k| record[*k] != verified[*k])
            {
                return Err("unverifiable, local or scripted dependency".into());
            }
            let pkg_file = rel.join("package.json");
            if !s.entries.contains_key(&pkg_file) {
                return Err("missing installed package manifest".into());
            }
            let data = json(&s.path.join(pkg_file))?;
            let expected_name = key.rsplit_once("node_modules/").unwrap().1;
            if data["name"] != expected_name || data["version"] != record["version"] {
                return Err("installed dependency differs from npm records".into());
            }
            found.insert(key);
        } else if !entry.dir {
            let lower = name.to_ascii_lowercase();
            if !matches!(
                extension(&lower),
                "js" | "cjs"
                    | "mjs"
                    | "ts"
                    | "cts"
                    | "mts"
                    | "jsx"
                    | "tsx"
                    | "json"
                    | "map"
                    | "css"
                    | "md"
                    | "mdx"
                    | "scss"
                    | "less"
                    | "svg"
                    | "txt"
                    | "html"
                    | "yml"
                    | "yaml"
            ) && !matches!(
                lower.as_str(),
                "license"
                    | "licence"
                    | "changelog"
                    | "readme"
                    | "authors"
                    | "notice"
                    | "copying"
                    | ".editorconfig"
            ) {
                return Err(format!("unrecognized package file {rel:?}"));
            }
        }
    }
    if found.len() != packages.len() {
        return Err("incomplete npm installation".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    fn write(root: &Path, name: &str, data: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    fn cargo_fixture(root: &Path) {
        write(
            root,
            "Cargo.toml",
            "[package]\nname = 'sample'\nversion = '0.1.0'\n",
        );
        write(
            root,
            "target/CACHEDIR.TAG",
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        );
        write(root, "target/debug/.cargo-lock", "");
        write(
            root,
            "target/debug/build/sample/0011223344556677/out/libsample.rlib",
            "rlib",
        );
        write(
            root,
            "target/debug/build/sample/0011223344556677/fingerprint/lib-sample.json",
            "{}",
        );
    }
    fn npm_fixture(root: &Path) {
        let project = json!({"dependencies":{"@scope/pkg":"1.0.0"}});
        let pkg = json!({"version":"1.0.0","resolved":"https://registry.npmjs.org/@scope/pkg/-/pkg-1.0.0.tgz","integrity":format!("sha512-{}==","A".repeat(86))});
        write(root, "package.json", &project.to_string());
        write(
            root,
            "package-lock.json",
            &json!({"lockfileVersion":3,"packages":{"":project,"node_modules/@scope/pkg":pkg}})
                .to_string(),
        );
        write(
            root,
            "node_modules/@scope/pkg/package.json",
            r#"{"name":"@scope/pkg","version":"1.0.0"}"#,
        );
        write(
            root,
            "node_modules/@scope/pkg/index.js",
            "module.exports = 1",
        );
        write(
            root,
            "node_modules/.package-lock.json",
            &json!({"lockfileVersion":3,"packages":{"node_modules/@scope/pkg":pkg}}).to_string(),
        );
    }

    #[test]
    fn cargo_checks_content_and_profile_locks_again_after_preview() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        cargo_fixture(root);
        let path = root.join("target");
        let snapshot = verify(&path, root).unwrap();
        assert!(snapshot.valid());
        let lock = File::options()
            .read(true)
            .write(true)
            .open(path.join("debug/.cargo-lock"))
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&lock).unwrap();
        assert!(!snapshot.valid());
        drop(lock);
        assert!(snapshot.valid());
        write(root, "target/debug/unexplained.bin", "private");
        assert!(!snapshot.valid());
        assert!(verify(&path, root)
            .unwrap_err()
            .contains("unrecognized Cargo"));
    }

    #[test]
    fn custom_cargo_requires_the_nearest_package_and_rechecks_its_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        cargo_fixture(root);
        let owner = root.join("scratch");
        fs::create_dir(&owner).unwrap();
        let path = owner.join("ci-target");
        fs::rename(root.join("target"), &path).unwrap();
        assert!(verify(&path, root).unwrap_err().contains("fingerprint"));
        let fingerprint = "debug/build/sample/0011223344556677/fingerprint";
        for file in ["invoked.timestamp", "lib-sample"] {
            write(&path, &format!("{fingerprint}/{file}"), "sample");
        }
        write(
            &path,
            &format!("{fingerprint}/lib-sample.json"),
            r#"{"rustc":1,"target":2,"profile":3}"#,
        );
        // A lookup bounded to a smaller checkout must never use the outer manifest.
        assert!(verify(&path, &owner).is_err());
        let first = verify(&path, root).unwrap();
        assert!(first.valid());
        write(&owner, "Cargo.toml", "[package]\nname = 'different'\n");
        assert!(!first.valid());
        assert!(verify(&path, root).unwrap_err().contains("fingerprint"));
        write(&owner, "Cargo.toml", "[package]\nname = 'sample'\n");
        let second = verify(&path, root).unwrap();
        assert!(!first.valid());
        assert!(second.valid());
        write(
            &owner,
            "Cargo.toml",
            "[package]\nname = 'sample'\nversion = '0.2.0'\n",
        );
        assert!(!second.valid());
    }

    #[test]
    fn custom_cargo_accepts_only_internal_hard_links_and_legacy_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", "[package]\nname = 'test-tool'\n");
        let path = root.join("linux-target");
        write(&path, ".rustc_info.json", r#"{"rustc_fingerprint":123}"#);
        write(&path, "debug/.cargo-lock", "");
        let fingerprint = "debug/.fingerprint/test-tool-fedcba0987654321";
        write(&path, &format!("{fingerprint}/invoked.timestamp"), "");
        write(&path, &format!("{fingerprint}/bin-test-tool"), "hash");
        write(
            &path,
            &format!("{fingerprint}/bin-test-tool.json"),
            r#"{"rustc":1,"target":2,"profile":3}"#,
        );
        write(&path, "debug/test-tool", "binary");
        write(&path, "debug/test-tool.d", "target: src/main.rs");
        write(&path, "debug/deps/test-tool-abc.d", "target: src/main.rs");
        let output = path.join("debug/test-tool");
        fs::hard_link(&output, path.join("debug/deps/test-tool-abc")).unwrap();
        let snapshot = verify(&path, root).unwrap();
        assert!(snapshot.valid());
        fs::hard_link(&output, root.join("shared")).unwrap();
        assert!(!snapshot.valid());
        assert!(verify(&path, root)
            .unwrap_err()
            .contains("hard link outside"));
    }

    #[test]
    fn verified_nested_next_and_nuxt_outputs_are_separate_from_unrelated_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "apps/site/package.json",
            r#"{"dependencies":{"next":"16"}}"#,
        );
        write(
            root,
            "apps/site/.next/build-manifest.json",
            r#"{"pages":{}}"#,
        );
        write(root, "apps/site/.next/server/main.js", "export {}");
        let next = root.join("apps/site/.next");
        let snapshot = verify(&next, root).unwrap();
        write(root, "apps/site/source.ts", "local changes");
        assert!(snapshot.valid());
        write(root, "apps/site/.next/server/.env.local", "private");
        assert!(!snapshot.valid());
        assert!(verify(&next, root).unwrap_err().contains("sensitive"));
        write(
            root,
            "apps/admin/package.json",
            r#"{"devDependencies":{"nuxt":"4"}}"#,
        );
        write(
            root,
            "apps/admin/.nuxt/nuxt.json",
            r#"{"versions":{"nuxt":"4"}}"#,
        );
        write(root, "apps/admin/.nuxt/nuxt.d.ts", "export {}");
        assert!(verify(&root.join("apps/admin/.nuxt"), root)
            .unwrap()
            .valid());
    }

    #[test]
    fn npm_needs_local_evidence_and_blocks_modified_installations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        npm_fixture(root);
        let modules = root.join("node_modules");
        let snapshot = verify(&modules, root).unwrap();
        assert!(snapshot.valid());
        let file = File::options()
            .write(true)
            .open(modules.join("@scope/pkg/index.js"))
            .unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert!(!snapshot.valid());
        assert!(verify(&modules, root)
            .unwrap_err()
            .contains("possible local edit"));
    }

    #[test]
    fn replacement_lockfile_revokes_dependency_review() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        npm_fixture(root);
        let modules = root.join("node_modules");
        let snapshot = verify(&modules, root).unwrap();
        write(root, "package-lock.json", r#"{"packages":{}}"#);
        assert!(!snapshot.valid());
        assert!(verify(&modules, root).is_err());
    }

    #[test]
    fn linked_and_ambiguous_git_markers_cannot_bypass_review() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("packages/one");
        write(&project, "Cargo.toml", "[package]");
        write(&project, "target/debug/ok.rlib", "lib");
        let path = project.join("target");
        let ordinary = Snapshot::project(&path, root, &[]).unwrap();
        assert!(ordinary.selectable() && ordinary.valid());
        write(root, ".git", "gitdir: /unavailable/worktrees/one\n");
        assert!(!ordinary.valid());
        assert!(Snapshot::project(&path, root, &[])
            .unwrap_err()
            .contains("Worktree Cleaner"));
        assert!(verify(&path, root).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn control_characters_cannot_disguise_a_reviewed_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("ambiguous\npath");
        cargo_fixture(&project);
        let path = project.join("target");
        assert!(Snapshot::project(&path, root, &[]).is_err());
        assert!(verify(&path, root).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_and_nested_checkouts_are_not_artifact_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        cargo_fixture(root);
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("target/debug/deps")).unwrap();
        assert!(verify(&root.join("target"), root).is_err());
        let nested = root.join("nested");
        cargo_fixture(&nested);
        write(&nested, ".git", "gitdir: elsewhere\n");
        assert!(verify(&nested.join("target"), root).is_err());
    }
}
