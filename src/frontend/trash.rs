//! Only receipt IDs cross the selection boundary. The library owns the reviewed targets.
use crate::ui::format_bytes;
use anyhow::{anyhow, ensure, Result};
use dust::trash_review::{self, Item, Report};
use std::io::{self, BufRead, IsTerminal, Write};

const PHRASE: &str = "DELETE SELECTED";

#[derive(Debug, Clone, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Clone, clap::Subcommand)]
enum Action {
    /// List items in Trash that Dust can verify from its own receipts.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Review one or more receipt IDs for permanent deletion. Requires a terminal.
    Delete {
        /// Receipt IDs shown by dust trash list.
        #[arg(value_name = "ID", required = true)]
        ids: Vec<String>,
        /// Show the exact selection without deleting anything.
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    Desktop,
}

fn show_items(out: &mut impl Write, items: &[Item]) -> io::Result<()> {
    for item in items {
        writeln!(
            out,
            "{}  ·  {}  ·  {}\n  Original  {:?}\n  In Trash  {:?}",
            item.id.escape_default(),
            dust::format_unix_utc(item.timestamp_unix),
            format_bytes(item.bytes),
            item.source,
            item.trashed,
        )?;
    }
    Ok(())
}

fn confirmed(mut input: impl BufRead) -> io::Result<bool> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    // A partial line at EOF, extra spaces and the ordinary yes prompt all cancel.
    Ok(line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        == Some(PHRASE))
}

fn change(before: Option<u64>, after: Option<u64>) -> String {
    match (before, after) {
        (Some(a), Some(b)) if b > a => format!("+{}", format_bytes(b - a)),
        (Some(a), Some(b)) if b < a => format!("-{}", format_bytes(a - b)),
        (Some(_), Some(_)) => format_bytes(0),
        _ => "Unknown".into(),
    }
}

fn show_report(out: &mut impl Write, report: &Report) -> io::Result<()> {
    for result in &report.outcomes {
        writeln!(
            out,
            "{}  {}  {:?}  {:?}",
            result.status,
            result.id.escape_default(),
            result.source,
            result.message,
        )?;
    }
    // Adjacent readings can round to the same GiB value for a small cleanup.
    let available = |v: Option<u64>| match v {
        Some(n) if n >= 1024 => format!("{} ({n} B)", format_bytes(n)),
        Some(n) => format_bytes(n),
        None => "Unknown".into(),
    };
    writeln!(
        out,
        "Available before  {}\nAvailable after   {}\nObserved change   {}\nOther disk activity and delayed space recovery can affect this measurement.",
        available(report.before),
        available(report.after),
        change(report.before, report.after)
    )
}

pub fn run(args: Args) -> Result<()> {
    match args.action {
        Action::List { json } => {
            let inventory = trash_review::list().map_err(|e| anyhow!("{e:?}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&inventory)?);
            } else {
                for warning in &inventory.warnings {
                    eprintln!("Warning: {warning:?}");
                }
                if inventory.items.is_empty() {
                    println!("No verified Dust items in Trash.");
                } else {
                    show_items(&mut io::stdout().lock(), &inventory.items)?;
                    println!("To review a selection, run dust trash delete <ID>... --dry-run");
                }
            }
        }
        Action::Delete { ids, dry_run } => {
            ensure!(
                dry_run || (io::stdin().is_terminal() && io::stdout().is_terminal()),
                "Permanent deletion requires an interactive terminal. Use --dry-run to preview."
            );
            let review =
                trash_review::preview(&ids).map_err(|e| anyhow!("Review blocked: {e:?}"))?;
            let mut out = io::stdout().lock();
            show_items(&mut out, review.items())?;
            let bytes = review
                .items()
                .iter()
                .map(|i| i.bytes)
                .fold(0u64, u64::saturating_add);
            writeln!(
                out,
                "Selected {} · Logical size {}\nPermanent deletion cannot be undone. You will lose the ability to restore these items.",
                review.items().len(), format_bytes(bytes)
            )?;
            if dry_run {
                writeln!(out, "Dry run. Nothing changed.")?;
                return Ok(());
            }
            write!(
                out,
                "Type {PHRASE} to permanently delete this selection, or press Enter to cancel. "
            )?;
            out.flush()?;
            if !confirmed(io::stdin().lock())? {
                writeln!(out, "Canceled. Nothing changed.")?;
                return Ok(());
            }
            let report = review.confirm().map_err(|e| anyhow!("{e:?}"))?;
            show_report(&mut out, &report)?;
            ensure!(
                report.outcomes.len() == ids.len()
                    && report.outcomes.iter().all(|r| r.status == "deleted"),
                "Deletion incomplete. Use dust trash list to review the remaining items."
            );
        }
        #[cfg(target_os = "macos")]
        Action::Desktop => return desktop::run(),
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod desktop {
    use super::*;
    use dust::trash_review::Review;
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::{
        collections::{hash_map::RandomState, HashSet},
        hash::BuildHasher,
    };

    #[derive(Deserialize)]
    #[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
    enum Request {
        List {},
        Preview { ids: Vec<String> },
        Confirm { token: String, phrase: String },
        Cancel {},
    }

    #[derive(Default)]
    struct Session {
        listed: HashSet<String>,
        pending: Option<(String, Review)>,
    }

    impl Session {
        fn reply(&mut self, line: &str) -> Result<Value> {
            // Every request consumes the previous step, even a malformed confirmation.
            let listed = std::mem::take(&mut self.listed);
            let pending = self.pending.take();
            match serde_json::from_str(line)? {
                Request::List {} => {
                    let inventory = trash_review::list().map_err(anyhow::Error::msg)?;
                    self.listed = inventory.items.iter().map(|item| item.id.clone()).collect();
                    Ok(json!({"inventory":inventory}))
                }
                Request::Preview { ids } => {
                    ensure!(
                        !ids.is_empty() && ids.iter().all(|id| listed.contains(id)),
                        "Refresh Trash and select verified items first"
                    );
                    let review = trash_review::preview(&ids).map_err(anyhow::Error::msg)?;
                    let token = format!("{:016x}", RandomState::new().hash_one(&ids));
                    let response = json!({"preview":{"items":review.items(),"token":token}});
                    self.pending = Some((token, review));
                    Ok(response)
                }
                Request::Confirm { token, phrase } => {
                    let (expected, review) =
                        pending.ok_or_else(|| anyhow!("No pending Trash review"))?;
                    ensure!(
                        token == expected && phrase == PHRASE,
                        "Trash confirmation expired or incorrect"
                    );
                    ensure!(
                        crate::desktop::bundled_parent(),
                        "Confirmation requires the bundled Dust app"
                    );
                    Ok(json!({"report":review.confirm().map_err(anyhow::Error::msg)?}))
                }
                Request::Cancel {} => Ok(json!({"canceled":true})),
            }
        }
    }

    pub(super) fn run() -> Result<()> {
        let mut session = Session::default();
        let mut out = io::stdout().lock();
        for line in io::stdin().lock().lines() {
            let response = session
                .reply(&line?)
                .unwrap_or_else(|e| json!({"error":e.to_string()}));
            writeln!(out, "{response}")?;
            out.flush()?;
        }
        Ok(())
    }

    #[test]
    fn requests_require_live_selection_and_reject_extra_fields() {
        let mut session = Session::default();
        let confirm = r#"{"action":"confirm","token":"stale","phrase":"DELETE SELECTED"}"#;
        assert!(session.reply(confirm).is_err());
        assert!(session
            .reply(r#"{"action":"preview","ids":["unknown"]}"#)
            .is_err());
        assert!(session
            .reply(r#"{"action":"cancel","other":"unexpected"}"#)
            .is_err());
        assert!(session
            .reply(r#"{"action":"confirm","token":"missing phrase"}"#)
            .is_err());
        assert_eq!(
            session.reply(r#"{"action":"cancel"}"#).unwrap(),
            json!({"canceled":true})
        );
        assert!(session.reply(confirm).is_err());
        assert!(!crate::desktop::bundled_parent());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;

    #[test]
    fn only_explicit_selection_accepts_preview_and_no_force_flag() {
        assert!(Cli::try_parse_from(["dust", "trash", "list", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["dust", "trash", "delete", "1-2", "3-4", "-n"]).is_ok());
        for invalid in ["--yes", "--force", "--all", "--json"] {
            assert!(Cli::try_parse_from(["dust", "trash", "delete", "1-2", invalid]).is_err());
        }
        assert!(Cli::try_parse_from(["dust", "trash", "delete"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--yes", "trash", "delete", "1-2"]).is_err());
    }

    #[test]
    fn consent_requires_the_exact_phrase_and_a_complete_line() {
        for input in [
            "",
            "\n",
            "yes\n",
            "delete selected\n",
            "DELETE SELECTED",
            "DELETE SELECTED \n",
        ] {
            assert!(!confirmed(input.as_bytes()).unwrap());
        }
        for input in ["DELETE SELECTED\n", "DELETE SELECTED\r\n"] {
            assert!(confirmed(input.as_bytes()).unwrap());
        }
    }

    #[test]
    fn available_change_is_signed_and_never_inferred_from_item_size() {
        assert_eq!(change(Some(0), Some(1024)), "+1 KiB");
        assert_eq!(change(Some(2048), Some(1024)), "-1 KiB");
        assert_eq!(change(Some(1024), Some(1024)), "0 B");
        assert_eq!(change(None, Some(2048)), "Unknown");
        assert_eq!(change(Some(1024), None), "Unknown");
    }

    #[test]
    fn partial_batch_reports_one_measured_change_and_each_outcome() {
        let report = Report {
            before: Some(1_048_576),
            after: Some(1_048_577),
            outcomes: ["deleted", "skipped"]
                .into_iter()
                .enumerate()
                .map(|(i, status)| trash_review::Outcome {
                    id: format!("1-{i}"),
                    source: format!("/sample/{i}"),
                    status: status.into(),
                    message: "details".into(),
                })
                .collect(),
        };
        let mut out = Vec::new();
        show_report(&mut out, &report).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("deleted  1-0"));
        assert!(text.contains("skipped  1-1"));
        assert!(text.contains("1048576 B") && text.contains("1048577 B"));
        assert_eq!(text.matches("Observed change").count(), 1);
        assert!(text.contains("+1 B"));
    }

    #[test]
    fn path_controls_cannot_insert_a_second_selection_or_prompt() {
        let item = Item {
            id: "1-2".into(),
            source: "a\nDELETE SELECTED".into(),
            trashed: "a\x1b[2J".into(),
            bytes: 1024,
            timestamp_unix: 0,
        };
        let mut text = Vec::new();
        show_items(&mut text, &[item]).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains("a\\nDELETE SELECTED"));
        assert!(!text.contains('\x1b'));
    }
}
