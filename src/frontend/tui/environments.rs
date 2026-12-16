//! A line-oriented checklist keeps long paths and the final review in scrollback.
use crate::wsl::review::{Key, Review, Ticket};
use anyhow::{ensure, Result};
use dust::DeleteMode;
use std::io::{BufRead, Write};

pub(crate) fn run(
    review: &mut Review,
    dry_run: bool,
    input: impl BufRead,
    out: impl Write,
    execute: impl FnOnce(&mut Review, Ticket) -> Result<()>,
) -> Result<()> {
    if let Some(ticket) = checklist(review, dry_run, input, out)? {
        execute(review, ticket)?;
    }
    Ok(())
}

fn render(
    review: &Review,
    out: &mut impl Write,
    filter: &str,
    sort_size: bool,
    ticket: Option<&Ticket>,
) -> Result<Vec<Key>> {
    let mut visible = vec![];
    for (i, g) in review.groups.iter().enumerate() {
        let prefix = if i == 0 { "" } else { "WSL " };
        writeln!(out, "{i}  {prefix}{} [{}]", g.environment, g.status)?;
        if let (Some(user), Some(uid)) = (&g.username, g.uid) {
            writeln!(out, "  {user} (uid {uid})")?;
        }
        for warning in &g.warnings {
            writeln!(out, "  Warning: {warning}")?;
        }
        let mut rows: Vec<_> = g.rows.iter().collect();
        if sort_size {
            rows.sort_by_key(|r| std::cmp::Reverse(r.logical_bytes));
        }
        for r in rows {
            let key = (i, r.id);
            let selected = review.selected(key);
            if ticket.is_some() && !selected {
                continue;
            }
            if ![&r.path, &r.provider, &g.environment]
                .iter()
                .any(|s| s.to_lowercase().contains(filter))
            {
                continue;
            }
            visible.push(key);
            let check = if selected { "x" } else { " " };
            let state = if !r.complete {
                "partial, blocked"
            } else if !r.eligible {
                "blocked"
            } else if r.individual {
                "individual only"
            } else {
                "eligible"
            };
            let bytes = r
                .logical_bytes
                .map_or("unknown size".into(), |b| format!("{b} logical bytes"));
            writeln!(
                out,
                "  [{check}] {i}.{}  {}  {bytes}  {state}  {}\n      {}",
                r.id, r.provider, r.impact, r.path
            )?;
        }
        if let Some(t) = ticket {
            writeln!(out, "  Selected: {} unique logical bytes", t.bytes(i))?;
        }
    }
    Ok(visible)
}

fn checklist(
    review: &mut Review,
    dry_run: bool,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<Option<Ticket>> {
    let mut mode = if dry_run {
        DeleteMode::DryRun
    } else {
        DeleteMode::Trash
    };
    review.set_mode(mode);
    let mut filter = String::new();
    let mut sort_size = false;
    loop {
        let visible = render(review, &mut out, &filter, sort_size, None)?;
        if !dry_run {
            writeln!(out, "Type trash or permanent to change mode.")?;
        }
        writeln!(out,"{mode:?} | Enter group.id to toggle | all / clear visible | sort | /filter | / reset | preview | quit")?;
        write!(out, "> ")?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 || review.cancelled() {
            return Ok(None);
        }
        match line.trim() {
            "quit" | "q" | "cancel" => return Ok(None),
            command @ ("trash" | "permanent") if !dry_run => {
                mode = if command == "trash" {
                    DeleteMode::Trash
                } else {
                    DeleteMode::Permanent
                };
                review.set_mode(mode);
            }
            "sort" => sort_size = !sort_size,
            "all" => review.bulk(&visible, true),
            "clear" => review.bulk(&visible, false),
            "preview" => {
                let ticket = review.preview()?;
                ensure!(review.current(&ticket), "Stale preview");
                writeln!(out, "{:?} | {} selected", ticket.mode(), ticket.count())?;
                render(review, &mut out, "", false, Some(&ticket))?;
                if dry_run || ticket.count() == 0 {
                    writeln!(out, "No files changed")?;
                    return Ok(None);
                }
                let phrase = if ticket.mode() == DeleteMode::Permanent {
                    writeln!(
                        out,
                        "Warning: permanent deletion is irreversible and bypasses Trash."
                    )?;
                    "DELETE PERMANENTLY"
                } else {
                    "MOVE TO TRASH"
                };
                write!(out,"Type {phrase} to confirm these exact rows, or back to edit. Anything else cancels. > ")?;
                out.flush()?;
                line.clear();
                if input.read_line(&mut line)? == 0 || review.cancelled() {
                    return Ok(None);
                }
                let answer = line.trim_end_matches(['\r', '\n']);
                if answer == "back" {
                    continue;
                }
                return Ok((answer == phrase && review.current(&ticket)).then_some(ticket));
            }
            command if command.starts_with('/') => filter = command[1..].trim().to_lowercase(),
            command => {
                let key = command
                    .split_once('.')
                    .and_then(|(g, id)| Some((g.parse().ok()?, id.parse().ok()?)));
                if let Some(key) = key.filter(|key| visible.contains(key)) {
                    review.toggle(key);
                } else {
                    writeln!(out, "Enter a visible group.id or a listed command.")?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wsl_review_revision_cancel_and_dry_run() {
        let mut review = crate::wsl::review::tests::fixture();
        for command in ["quit\n", "", "preview\n"] {
            let mut out = Vec::new();
            run(&mut review, true, command.as_bytes(), &mut out, |_, _| {
                panic!("dry run dispatched")
            })
            .unwrap();
            assert_eq!(
                String::from_utf8(out).unwrap().contains("No files changed"),
                command == "preview\n"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn wsl_confirm_exact_mode() {
        for (commands, expected) in [
            ("1.1\npreview\nMOVE TO TRASH\n", Some(DeleteMode::Trash)),
            ("1.1\npermanent\npreview\nMOVE TO TRASH\n", None),
            (
                "1.1\npermanent\npreview\nDELETE PERMANENTLY\n",
                Some(DeleteMode::Permanent),
            ),
            ("1.3\npreview\nMOVE TO TRASH\n", None),
            ("1.1\npreview\ncancel\n", None),
            ("1.1\npreview\n", None),
            ("1.1\npreview\nyes\n", None),
            ("1.1\npreview\nback\npermanent\nquit\n", None),
        ] {
            let log = tempfile::NamedTempFile::new().unwrap();
            let mut review = crate::wsl::review::tests::with_session(log.path());
            let mut out = Vec::new();
            let mut calls = Vec::new();
            run(
                &mut review,
                false,
                commands.as_bytes(),
                &mut out,
                |review, ticket| {
                    assert!(review.current(&ticket));
                    assert_eq!(ticket.count(), 1);
                    assert_eq!(ticket.bytes(0), 0);
                    calls.push(ticket.mode());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(calls.len(), usize::from(expected.is_some()));
            assert_eq!(calls.first().copied(), expected);
            if expected == Some(DeleteMode::Permanent) {
                assert!(String::from_utf8(out).unwrap().contains("irreversible"));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn wsl_review_revision_exact_preview() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let mut review = crate::wsl::review::tests::with_preview(log.path(), 30);
        let long = format!("/home/{}/exact-end", "a".repeat(300));
        review.groups[1].rows[0].path = long.clone();
        let mut out = Vec::new();
        let commands = b"/Ubuntu\nsort\nall\n1.2\n/Debian\npreview\n";
        assert!(checklist(&mut review, true, commands.as_slice(), &mut out)
            .unwrap()
            .is_none());
        let out = String::from_utf8(out).unwrap();
        let summary = out.split_once("2 selected").unwrap().1;
        assert!(summary.contains(&long) && summary.contains("30 unique logical bytes"));
        assert!(!summary.contains("2.1"));
        let request: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(log.path()).unwrap()).unwrap();
        assert_eq!(request["kind"], "preview");
        assert_eq!(request["mode"], "dry_run");
        assert_eq!(
            request["selected"],
            serde_json::json!([{"id":1,"individual":false},{"id":2,"individual":true}])
        );
    }
}
