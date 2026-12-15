//! Check module ownership without compiling the terminal or launching Dust.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn visit_modules(
    file: &Path,
    directory: &Path,
    remaining: &mut BTreeSet<PathBuf>,
    problems: &mut Vec<String>,
) -> Result<()> {
    if !remaining.remove(file) {
        problems.push(format!("missing module file {}", file.display()));
        return Ok(());
    }
    let source = fs::read_to_string(file)?;
    let syntax = syn::parse_file(&source).map_err(|err| format!("{}: {err}", file.display()))?;
    for item in syntax.items {
        let syn::Item::Mod(module) = item else {
            continue;
        };
        let name = module.ident.to_string();
        if module.attrs.iter().any(|attr| attr.path().is_ident("path")) {
            problems.push(format!(
                "{}: remove #[path] from {name} and use a sibling module",
                file.display()
            ));
            continue;
        }
        if module.content.is_some() {
            continue;
        }
        if file.ends_with("src/lib.rs") && name == "frontend" {
            problems.push("src/lib.rs: keep frontend modules under src/frontend/main.rs".into());
            continue;
        }
        let child = directory.join(&name);
        let leaf = child.with_extension("rs");
        let branch = child.join("mod.rs");
        match (leaf.is_file(), branch.is_file()) {
            (true, true) => problems.push(format!(
                "keep only one of {} and {}",
                leaf.display(),
                branch.display()
            )),
            (false, false) => problems.push(format!(
                "{}: create {} or {} for mod {name}",
                file.display(),
                leaf.display(),
                branch.display()
            )),
            (true, false) => visit_modules(&leaf, &child, remaining, problems)?,
            (false, true) => visit_modules(&branch, &child, remaining, problems)?,
        }
    }
    Ok(())
}

fn check_structure(src: &Path) -> Result<Vec<String>> {
    let mut remaining = BTreeSet::new();
    for entry in WalkDir::new(src) {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "rs") && entry.file_type().is_file() {
            remaining.insert(entry.into_path());
        }
    }
    let mut problems = Vec::new();
    for root in ["lib.rs", "frontend/main.rs"] {
        let file = src.join(root);
        visit_modules(&file, file.parent().unwrap(), &mut remaining, &mut problems)?;
    }
    for path in remaining {
        problems.push(format!(
            "{}: unreachable from either crate root. Declare it with mod in its parent or move integration tests to tests/",
            path.display()
        ));
    }
    Ok(problems)
}

#[test]
fn every_source_file_belongs_to_the_library_or_frontend() -> Result<()> {
    let problems = check_structure(Path::new("src"))?;
    assert!(
        problems.is_empty(),
        "Project structure violations:\n{}",
        problems.join("\n")
    );
    Ok(())
}

#[test]
fn detects_orphans_and_cross_boundary_modules_without_matching_comments() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("frontend"))?;
    fs::write(src.join("lib.rs"), "// mod orphan;\nmod frontend;")?;
    fs::write(src.join("orphan.rs"), "")?;
    fs::write(src.join("frontend/main.rs"), "fn main() {}")?;

    let problems = check_structure(&src)?;
    assert_eq!(problems.len(), 2);
    assert!(problems.iter().any(|p| p.contains("keep frontend")));
    assert!(problems.iter().any(|p| p.contains("orphan.rs")));
    Ok(())
}

#[test]
fn reports_conflicting_and_missing_files_and_path_overrides() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("frontend/tui"))?;
    fs::write(
        src.join("lib.rs"),
        r#"#[path = "frontend/main.rs"] mod bypass;"#,
    )?;
    fs::write(
        src.join("frontend/main.rs"),
        "mod tui; mod missing; fn main() {}",
    )?;
    fs::write(src.join("frontend/tui.rs"), "")?;
    fs::write(src.join("frontend/tui/mod.rs"), "")?;

    let problems = check_structure(&src)?;
    assert!(problems.iter().any(|p| p.contains("remove #[path]")));
    assert!(problems.iter().any(|p| p.contains("keep only one")));
    assert!(problems.iter().any(|p| p.contains("missing.rs")));
    Ok(())
}
