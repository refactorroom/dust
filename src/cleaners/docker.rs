use std::time::Duration;

use crate::cleaners::{skipped_result, CleanCategory, CleanResult, CleanStatus, Cleaner};
use crate::utils::{command_exists, run_command_capture, run_command_capture_with_timeout};
use crate::DeleteMode;

const DOCKER_DF_ARGS: &[&str] = &["system", "df", "--format", "{{.Type}}\t{{.Reclaimable}}"];
const DOCKER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const TRASH_SKIP_REASON: &str = "Docker caches cannot be moved to Trash; re-run without --trash";
const UNAVAILABLE_SKIP_REASON: &str = "docker not installed or daemon unavailable";

#[derive(Debug)]
struct DockerCleanerSpec {
    name: &'static str,
    df_type: &'static str,
    prune_args: &'static [&'static str],
}

const BUILD_CACHE_SPEC: DockerCleanerSpec = DockerCleanerSpec {
    name: "Docker Build Cache",
    df_type: "Build Cache",
    prune_args: &["builder", "prune", "-f"],
};

const DANGLING_IMAGES_SPEC: DockerCleanerSpec = DockerCleanerSpec {
    name: "Docker Dangling Images",
    df_type: "Images",
    prune_args: &["image", "prune", "-f"],
};

#[derive(Debug, Clone)]
struct DockerCleanerInner {
    spec: &'static DockerCleanerSpec,
    daemon_available: bool,
    reclaimable_bytes: u64,
}

impl DockerCleanerInner {
    fn from_df_output(spec: &'static DockerCleanerSpec, df_output: Option<&str>) -> Self {
        match df_output {
            Some(output) => Self {
                spec,
                daemon_available: true,
                reclaimable_bytes: parse_docker_df_reclaimable(output, spec.df_type),
            },
            None => Self {
                spec,
                daemon_available: false,
                reclaimable_bytes: 0,
            },
        }
    }

    fn detect_from_env(spec: &'static DockerCleanerSpec) -> Self {
        let df_output = query_docker_df();
        Self::from_df_output(spec, df_output.as_deref())
    }

    #[cfg(test)]
    fn with_state(
        spec: &'static DockerCleanerSpec,
        daemon_available: bool,
        reclaimable_bytes: u64,
    ) -> Self {
        Self {
            spec,
            daemon_available,
            reclaimable_bytes,
        }
    }

    fn detect(&self) -> bool {
        self.daemon_available
    }

    fn estimate_size(&self) -> u64 {
        if self.daemon_available {
            self.reclaimable_bytes
        } else {
            0
        }
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(
                self.spec.name,
                CleanCategory::Docker,
                UNAVAILABLE_SKIP_REASON,
            );
        }

        match mode {
            DeleteMode::DryRun => CleanResult {
                target: self.spec.name.to_string(),
                category: CleanCategory::Docker,
                bytes: self.reclaimable_bytes,
                status: CleanStatus::DryRun,
            },
            DeleteMode::Trash => {
                skipped_result(self.spec.name, CleanCategory::Docker, TRASH_SKIP_REASON)
            }
            DeleteMode::Permanent => match run_command_capture("docker", self.spec.prune_args) {
                Ok(_) => {
                    let freed = query_docker_df()
                        .map(|output| {
                            let after = parse_docker_df_reclaimable(&output, self.spec.df_type);
                            self.reclaimable_bytes.saturating_sub(after)
                        })
                        .unwrap_or(0);
                    CleanResult {
                        target: self.spec.name.to_string(),
                        category: CleanCategory::Docker,
                        bytes: freed,
                        status: CleanStatus::Freed,
                    }
                }
                Err(err) => CleanResult {
                    target: self.spec.name.to_string(),
                    category: CleanCategory::Docker,
                    bytes: 0,
                    status: CleanStatus::Error(err.to_string()),
                },
            },
        }
    }
}

fn query_docker_df() -> Option<String> {
    if !command_exists("docker") {
        return None;
    }
    run_command_capture_with_timeout("docker", DOCKER_DF_ARGS, DOCKER_PROBE_TIMEOUT).ok()
}

pub(crate) fn build_docker_cleaners() -> (DockerBuildCacheCleaner, DockerDanglingImagesCleaner) {
    let df_output = query_docker_df();
    (
        DockerBuildCacheCleaner(DockerCleanerInner::from_df_output(
            &BUILD_CACHE_SPEC,
            df_output.as_deref(),
        )),
        DockerDanglingImagesCleaner(DockerCleanerInner::from_df_output(
            &DANGLING_IMAGES_SPEC,
            df_output.as_deref(),
        )),
    )
}

/// Parses a Docker human-readable size (e.g. `"1.42GB"`, `"1.5GB (100%)"`, `"2GiB"`) into bytes.
pub fn parse_docker_size(input: &str) -> u64 {
    let size_part = input.split('(').next().unwrap_or("").trim();
    if size_part.is_empty() {
        return 0;
    }

    let num_end = size_part
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(size_part.len());
    let num_str = size_part[..num_end].trim();
    let unit_str = size_part[num_end..].trim();

    let Ok(value) = num_str.parse::<f64>() else {
        return 0;
    };
    if !value.is_finite() || value < 0.0 {
        return 0;
    }

    let multiplier: f64 = match unit_str.to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" => 1_000.0,
        "mb" => 1_000_000.0,
        "gb" => 1_000_000_000.0,
        "tb" => 1_000_000_000_000.0,
        "pb" => 1_000_000_000_000_000.0,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "pib" => 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return 0,
    };

    let bytes = (value * multiplier).round();
    if !bytes.is_finite() || bytes < 0.0 {
        0
    } else if bytes >= u64::MAX as f64 {
        u64::MAX
    } else {
        bytes as u64
    }
}

pub(crate) fn parse_docker_df_reclaimable(output: &str, entry_type: &str) -> u64 {
    for line in output.lines() {
        let Some((kind, reclaimable)) = line.split_once('\t') else {
            continue;
        };
        if kind.trim().eq_ignore_ascii_case(entry_type) {
            return parse_docker_size(reclaimable.trim());
        }
    }
    0
}

/// Cleans Docker BuildKit / builder cache via `docker builder prune -f`.
pub struct DockerBuildCacheCleaner(DockerCleanerInner);

impl DockerBuildCacheCleaner {
    /// Creates a cleaner by checking `docker` and querying `docker system df`.
    pub fn new() -> Self {
        Self(DockerCleanerInner::detect_from_env(&BUILD_CACHE_SPEC))
    }

    /// Creates a cleaner with explicit daemon availability and reclaimable size (used in tests).
    #[cfg(test)]
    pub fn with_state(daemon_available: bool, reclaimable_bytes: u64) -> Self {
        Self(DockerCleanerInner::with_state(
            &BUILD_CACHE_SPEC,
            daemon_available,
            reclaimable_bytes,
        ))
    }
}

impl Default for DockerBuildCacheCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for DockerBuildCacheCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Docker
    }

    fn detect(&self) -> bool {
        self.0.detect()
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

/// Cleans dangling Docker images via `docker image prune -f`.
pub struct DockerDanglingImagesCleaner(DockerCleanerInner);

impl DockerDanglingImagesCleaner {
    /// Creates a cleaner by checking `docker` and querying `docker system df`.
    pub fn new() -> Self {
        Self(DockerCleanerInner::detect_from_env(&DANGLING_IMAGES_SPEC))
    }

    /// Creates a cleaner with explicit daemon availability and reclaimable size (used in tests).
    #[cfg(test)]
    pub fn with_state(daemon_available: bool, reclaimable_bytes: u64) -> Self {
        Self(DockerCleanerInner::with_state(
            &DANGLING_IMAGES_SPEC,
            daemon_available,
            reclaimable_bytes,
        ))
    }
}

impl Default for DockerDanglingImagesCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for DockerDanglingImagesCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Docker
    }

    fn detect(&self) -> bool {
        self.0.detect()
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaners::{CleanCategory, CleanStatus, Cleaner};
    use crate::DeleteMode;

    #[test]
    fn parse_docker_size_handles_decimal_and_binary_units() {
        assert_eq!(parse_docker_size("0B"), 0);
        assert_eq!(parse_docker_size("512kB"), 512_000);
        assert_eq!(parse_docker_size("1.5GB (100%)"), 1_500_000_000);
        assert_eq!(parse_docker_size("2GiB"), 2 * 1024 * 1024 * 1024);
        assert_eq!(parse_docker_size("12.5kB"), 12_500);
        assert_eq!(parse_docker_size("512MB"), 512_000_000);
        assert_eq!(parse_docker_size("1.42GB"), 1_420_000_000);
        assert_eq!(
            parse_docker_size("3.2GiB"),
            (3.2 * 1024.0 * 1024.0 * 1024.0_f64).round() as u64
        );
        assert_eq!(parse_docker_size("0B (0%)"), 0);
        assert_eq!(parse_docker_size(""), 0);
        assert_eq!(parse_docker_size("not-a-size"), 0);
    }

    #[test]
    fn parse_docker_df_reclaimable_parses_images_and_build_cache_rows() {
        let df_output = "\
Images\t2.5GB (50%)
Containers\t128MB (10%)
Local Volumes\t0B (0%)
Build Cache\t1.42GB (100%)
";
        assert_eq!(
            parse_docker_df_reclaimable(df_output, "Build Cache"),
            1_420_000_000
        );
        assert_eq!(
            parse_docker_df_reclaimable(df_output, "Images"),
            2_500_000_000
        );
        assert_eq!(parse_docker_df_reclaimable("", "Build Cache"), 0);
        assert_eq!(
            parse_docker_df_reclaimable("Images\t512MB", "Build Cache"),
            0
        );
    }

    #[test]
    fn docker_cleaner_skips_when_daemon_unavailable_and_refuses_trash_silently() {
        let offline = DockerBuildCacheCleaner::with_state(false, 0);
        assert!(!offline.detect());
        assert_eq!(offline.estimate_size(), 0);
        assert!(matches!(
            offline.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            offline.clean(DeleteMode::Trash).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            offline.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));

        let online = DockerBuildCacheCleaner::with_state(true, 1_000_000);
        assert!(online.detect());
        assert_eq!(online.category(), CleanCategory::Docker);
        assert_eq!(online.estimate_size(), 1_000_000);

        let dry = online.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 1_000_000);

        let trash = online.clean(DeleteMode::Trash);
        assert_eq!(
            trash.status,
            CleanStatus::Skipped(
                "Docker caches cannot be moved to Trash; re-run without --trash".to_string()
            )
        );
        assert_eq!(trash.bytes, 0);

        let offline_images = DockerDanglingImagesCleaner::with_state(false, 0);
        assert!(!offline_images.detect());
        assert!(matches!(
            offline_images.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));

        let online_images = DockerDanglingImagesCleaner::with_state(true, 2_000_000);
        assert!(online_images.detect());
        assert_eq!(online_images.category(), CleanCategory::Docker);
        assert_eq!(online_images.estimate_size(), 2_000_000);

        let dry_images = online_images.clean(DeleteMode::DryRun);
        assert_eq!(dry_images.status, CleanStatus::DryRun);
        assert_eq!(dry_images.bytes, 2_000_000);

        let trash_images = online_images.clean(DeleteMode::Trash);
        assert_eq!(
            trash_images.status,
            CleanStatus::Skipped(
                "Docker caches cannot be moved to Trash; re-run without --trash".to_string()
            )
        );
        assert_eq!(trash_images.bytes, 0);
    }
}
