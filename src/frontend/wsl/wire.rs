use anyhow::{ensure, Result};
#[cfg(any(windows, test))]
use dust::Recovery;
use serde::{Deserialize, Serialize};
#[cfg(any(windows, test))]
use std::collections::HashSet;

pub(super) const PROTOCOL: u32 = 1;
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Trash,
    Permanent,
    DryRun,
}

#[cfg(target_os = "linux")]
impl From<Mode> for dust::DeleteMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Trash => Self::Trash,
            Mode::Permanent => Self::Permanent,
            Mode::DryRun => Self::DryRun,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub id: u64,
    pub individual: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Storage {
        protocol: u32,
        version: String,
        seq: u64,
    },
    Execute {
        protocol: u32,
        version: String,
        seq: u64,
        revision: u64,
    },
    Cancel {
        protocol: u32,
        version: String,
        seq: u64,
    },
    Preview {
        protocol: u32,
        version: String,
        seq: u64,
        mode: Mode,
        selected: Vec<Selection>,
    },
    Scan {
        protocol: u32,
        version: String,
        seq: u64,
    },
}

impl Request {
    pub(super) fn header(&self) -> (u32, &str, u64) {
        match self {
            Self::Storage {
                protocol,
                version,
                seq,
            }
            | Self::Scan {
                protocol,
                version,
                seq,
            }
            | Self::Execute {
                protocol,
                version,
                seq,
                ..
            }
            | Self::Cancel {
                protocol,
                version,
                seq,
            }
            | Self::Preview {
                protocol,
                version,
                seq,
                ..
            } => (*protocol, version, *seq),
        }
    }
    #[cfg(any(windows, test))]
    pub(super) fn scan(seq: u64) -> Self {
        Self::Scan {
            protocol: PROTOCOL,
            version: VERSION.into(),
            seq,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub id: u64,
    pub provider: String,
    pub path: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub logical_bytes: Option<u64>,
    pub complete: bool,
    pub eligible: bool,
    pub impact: String,
    pub individual: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Completed,
    Failed,
    Skipped,
    Canceled,
}

impl Status {
    pub(super) fn from_result(result: &dust::CleanResult) -> (Self, String) {
        use dust::CleanStatus::*;
        match &result.status {
            Deleted | Freed => (Self::Completed, String::new()),
            Moved(reason) => (Self::Completed, display_text(reason)),
            Error(reason) => (Self::Failed, display_text(reason)),
            Skipped(reason) => (Self::Skipped, display_text(reason)),
            Cancelled => (Self::Canceled, "Cleanup canceled".into()),
            DryRun => unreachable!("Dry run cannot be confirmed"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ErrorCode {
    Incompatible,
    Identity,
    InvalidRequest,
    ScanFailed,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Reply {
    Storage {
        protocol: u32,
        version: String,
        seq: u64,
        uid: u32,
        username: String,
        usage: dust::WslUsage,
    },
    Outcome {
        protocol: u32,
        version: String,
        seq: u64,
        id: u64,
        status: Status,
        logical_bytes: u64,
        reason: String,
    },
    Preview {
        protocol: u32,
        version: String,
        seq: u64,
        revision: u64,
        bytes: u64,
    },
    Scan {
        protocol: u32,
        version: String,
        seq: u64,
        uid: u32,
        username: String,
        warnings: Vec<String>,
        rows: Vec<Row>,
    },
    Error {
        protocol: u32,
        version: String,
        seq: u64,
        code: ErrorCode,
        message: String,
    },
}

#[cfg(any(windows, test))]
pub(super) fn decode(line: &[u8], seq: u64) -> Result<Reply> {
    let mut reply: Reply = parse(line)?;
    let (protocol, version, actual_seq) = match &reply {
        Reply::Storage {
            protocol,
            version,
            seq,
            ..
        }
        | Reply::Scan {
            protocol,
            version,
            seq,
            ..
        }
        | Reply::Outcome {
            protocol,
            version,
            seq,
            ..
        }
        | Reply::Preview {
            protocol,
            version,
            seq,
            ..
        }
        | Reply::Error {
            protocol,
            version,
            seq,
            ..
        } => (*protocol, version, *seq),
    };
    ensure!(
        protocol == PROTOCOL && version == VERSION,
        "Incompatible WSL helper protocol or package version"
    );
    ensure!(
        actual_seq != 0 && actual_seq == seq,
        "Mismatched WSL helper reply sequence"
    );
    match &mut reply {
        Reply::Storage {
            uid,
            username,
            usage,
            ..
        } => {
            ensure!(
                seq == 1 && *uid != 0 && !username.trim().is_empty() && username.len() <= 256,
                "Invalid WSL storage identity or sequence"
            );
            ensure!(
                usage.trash.len() <= 10
                    && usage.warnings.len() <= 16
                    && usage
                        .warnings
                        .iter()
                        .all(|w| !w.trim().is_empty() && w.len() <= 256),
                "Invalid WSL storage details"
            );
            ensure!(
                !usage.warnings.is_empty()
                    || [usage.root_used_bytes, usage.trash_bytes, usage.cache_bytes]
                        .iter()
                        .all(Option::is_some),
                "Missing WSL storage warning"
            );
            let mut names = HashSet::new();
            let mut remaining = usage.trash_bytes.unwrap_or_default();
            for (name, n) in &usage.trash {
                ensure!(
                    usage.trash_bytes.is_some()
                        && !name.is_empty()
                        && name.len() <= 1024
                        && !name.contains('/')
                        && names.insert(name)
                        && *n <= remaining,
                    "Invalid WSL Trash breakdown"
                );
                remaining -= *n;
            }
        }
        Reply::Outcome {
            id,
            status,
            logical_bytes,
            reason,
            ..
        } => {
            ensure!(
                *id > 0 && (*status != Status::Skipped || *logical_bytes == 0),
                "Invalid WSL outcome"
            );
            *reason = display_text(reason);
        }
        Reply::Preview { revision, .. } => ensure!(*revision == seq, "Invalid preview revision"),
        Reply::Scan {
            uid,
            username,
            warnings,
            rows,
            ..
        } => {
            ensure!(
                *uid != 0 && !username.trim().is_empty(),
                "Invalid WSL helper identity"
            );
            let mut ids = HashSet::with_capacity(rows.len());
            for row in rows {
                ensure!(
                    row.id != 0 && ids.insert(row.id),
                    "Invalid or duplicate WSL row ID"
                );
                let recovery = [
                    Recovery::Rebuildable,
                    Recovery::Downloadable,
                    Recovery::Expensive,
                    Recovery::Sensitive,
                    Recovery::Unknown,
                ]
                .into_iter()
                .find(|risk| risk.impact() == row.impact)
                .ok_or_else(|| anyhow::anyhow!("Invalid WSL recovery impact"))?;
                // Only these verified global layouts can produce cleanup handles.
                let expected = match row.provider.as_str() {
                    "go" => Some(Recovery::Rebuildable),
                    "npm" | "cargo" => Some(Recovery::Downloadable),
                    "playwright" => Some(Recovery::Expensive),
                    "gopls" | "golangci-lint" | "pip" | "uv" | "pnpm" | "yarn" | "bun" => None,
                    _ => anyhow::bail!("Invalid WSL provider"),
                };
                ensure!(
                    (!row.complete || row.logical_bytes.is_some())
                        && (!row.eligible || (row.complete && expected == Some(recovery)))
                        && row.individual == (row.eligible && recovery == Recovery::Expensive)
                        && row.path.starts_with('/')
                        && !row.path.contains('\0'),
                    "Invalid WSL scan row"
                );
                row.provider = display_text(&row.provider);
                row.path = display_text(&row.path);
                row.impact = display_text(&row.impact);
            }
            *username = display_text(username);
            for warning in warnings {
                *warning = display_text(warning);
            }
        }
        Reply::Error { message, .. } => {
            ensure!(
                !message.trim().is_empty(),
                "Missing WSL helper error message"
            );
            *message = display_text(message);
        }
    }
    Ok(reply)
}

fn parse<T: serde::de::DeserializeOwned>(line: &[u8]) -> Result<T> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    ensure!(line.len() <= MAX_FRAME, "WSL protocol frame exceeds 8 MiB");
    ensure!(!line.contains(&b'\n'), "Expected one WSL protocol frame");
    let text = std::str::from_utf8(line)?;
    serde_json::from_str(text).map_err(|_| anyhow::anyhow!("Malformed WSL protocol frame"))
}

#[cfg(target_os = "linux")]
pub(super) fn decode_request(line: &[u8]) -> Result<Request> {
    parse(line)
}

#[cfg(any(target_os = "linux", windows, test))]
pub(super) fn read_frame(input: &mut impl std::io::BufRead) -> Result<Option<Vec<u8>>> {
    use std::io::{BufRead, Read};
    let mut frame = Vec::new();
    let bytes = input
        .take((MAX_FRAME + 2) as u64)
        .read_until(b'\n', &mut frame)?;
    if bytes == 0 {
        return Ok(None);
    }
    ensure!(bytes <= MAX_FRAME + 1, "WSL protocol frame exceeds 8 MiB");
    ensure!(
        frame.pop() == Some(b'\n'),
        "Unterminated WSL protocol frame"
    );
    Ok(Some(frame))
}

#[cfg(any(target_os = "linux", windows, test))]
pub(super) fn write_frame(output: &mut impl std::io::Write, value: &impl Serialize) -> Result<()> {
    let frame = serde_json::to_vec(value)?;
    ensure!(frame.len() <= MAX_FRAME, "WSL protocol frame exceeds 8 MiB");
    output.write_all(&frame)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

pub(super) fn display_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
        {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_guest_wire() {
        let valid = serde_json::json!({"kind":"storage","protocol":1,"version":VERSION,"seq":1,"uid":1000,"username":"user",
            "usage":{"root_used_bytes":4096,"trash_bytes":null,"cache_bytes":0,"warnings":["trash_incomplete"],"trash":[]}});
        let check = |v: &serde_json::Value| decode(v.to_string().as_bytes(), 1);
        assert!(check(&valid).is_ok());
        for (key, bad) in [
            ("uid", 0.into()),
            ("version", "old".into()),
            ("seq", 2.into()),
            ("username", "".into()),
        ] {
            let mut value = valid.clone();
            value[key] = bad;
            assert!(check(&value).is_err());
        }
        let mut value = valid.clone();
        value["usage"]["trash"] = serde_json::json!([["bad", 1]]);
        assert!(check(&value).is_err());
        let mut value = valid;
        value["usage"]
            .as_object_mut()
            .unwrap()
            .remove("trash_bytes");
        assert!(check(&value).is_err());
    }

    #[test]
    fn wsl_wire_rejects() {
        assert_eq!(
            serde_json::to_value(Request::scan(1)).unwrap()["kind"],
            "scan"
        );
        let mut scan = serde_json::json!({
            "kind": "scan", "protocol": 1, "version": env!("CARGO_PKG_VERSION"), "seq": 1,
            "uid": 1000, "username": "test", "warnings": [],
            "rows": [{
                "id": 1, "provider": "cargo", "path": "/home/test/cache",
                "logical_bytes": 12, "complete": true, "eligible": true,
                "impact": Recovery::Downloadable.impact(), "individual": false
            }]
        });
        let encode = |value: &serde_json::Value| serde_json::to_vec(value).unwrap();
        assert!(decode(&encode(&scan), 1).is_ok());

        let mut duplicate = scan.clone();
        duplicate["rows"] = serde_json::json!([scan["rows"][0], scan["rows"][0]]);
        let duplicate_ids = encode(&duplicate);
        scan["seq"] = 2.into();
        let wrong_seq = encode(&scan);
        assert!(decode(&duplicate_ids, 1).is_err());
        assert!(decode(&wrong_seq, 1).is_err());
        assert!(!display_text("\u{1b}[2J\nConfirm").contains(char::is_control));
        assert_eq!(display_text("a\u{202e}b\u{2067}c"), "a\\u{202e}b\\u{2067}c");

        scan["seq"] = 1.into();
        for (field, invalid) in [
            ("uid", 0.into()),
            ("username", "".into()),
            ("protocol", 2.into()),
            ("version", "wrong".into()),
        ] {
            let mut invalid_scan = scan.clone();
            invalid_scan[field] = invalid;
            assert!(decode(&encode(&invalid_scan), 1).is_err(), "{field}");
        }
        for (field, invalid) in [
            ("complete", false.into()),
            ("logical_bytes", serde_json::Value::Null),
            ("id", 0.into()),
            ("provider", "".into()),
            ("provider", "pip".into()),
            ("provider", "other".into()),
            ("provider", "go".into()),
            ("provider", "playwright".into()),
            ("path", "relative".into()),
        ] {
            let mut invalid_scan = scan.clone();
            invalid_scan["rows"][0][field] = invalid;
            assert!(decode(&encode(&invalid_scan), 1).is_err(), "{field}");
        }
        for (impact, eligible, individual, valid) in [
            (Recovery::Expensive.impact(), true, false, false),
            (Recovery::Expensive.impact(), true, true, true),
            (Recovery::Expensive.impact(), false, false, true),
            (Recovery::Sensitive.impact(), true, false, false),
            (Recovery::Unknown.impact(), true, false, false),
            (Recovery::Unknown.impact(), false, false, true),
            (Recovery::Downloadable.impact(), true, true, false),
            ("Unknown impact text", true, false, false),
        ] {
            let mut candidate = scan.clone();
            if impact == Recovery::Expensive.impact() {
                candidate["rows"][0]["provider"] = "playwright".into();
            }
            candidate["rows"][0]["impact"] = impact.into();
            candidate["rows"][0]["eligible"] = eligible.into();
            candidate["rows"][0]["individual"] = individual.into();
            assert_eq!(decode(&encode(&candidate), 1).is_ok(), valid, "{impact}");
        }
        let mut malicious = scan.clone();
        malicious["rows"][0]["path"] = "/cache/\nConfirm".into();
        malicious["warnings"] = serde_json::json!(["\u{1b}[2J"]);
        let Reply::Scan { rows, warnings, .. } = decode(&encode(&malicious), 1).unwrap() else {
            panic!("expected scan reply");
        };
        assert_eq!(rows[0].path, "/cache/\\u{a}Confirm");
        assert_eq!(warnings, ["\\u{1b}[2J"]);

        let error = serde_json::json!({
            "kind": "error", "protocol": 1, "version": VERSION, "seq": 1,
            "code": "scan_failed", "message": "\u{202e}\nConfirm"
        });
        let Reply::Error { message, .. } = decode(&encode(&error), 1).unwrap() else {
            panic!("expected error reply");
        };
        assert_eq!(message, "\\u{202e}\\u{a}Confirm");
        assert!(decode(&[0xff], 1).is_err());
        assert!(decode(b"{", 1).is_err());
        assert!(decode(&vec![b' '; 8 * 1024 * 1024 + 1], 1).is_err());
    }
}
