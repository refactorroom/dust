#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sample {
    pub volume_id: String,
    pub file_id: u128,
    pub sampled_at: String,
    pub allocated_bytes: Option<u64>,
    pub volume_free_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Delta {
    pub disk_reduction_bytes: Option<i64>,
    pub volume_free_change_bytes: Option<i64>,
    pub warnings: Vec<String>,
}

pub(super) fn difference(before: &Sample, after: &Sample) -> Delta {
    if before.volume_id != after.volume_id || before.file_id != after.file_id {
        return Delta {
            disk_reduction_bytes: None,
            volume_free_change_bytes: None,
            warnings: vec!["disk_identity_mismatch".into()],
        };
    }

    let mut warnings = Vec::new();
    let mut subtract = |left: Option<u64>, right: Option<u64>, metric: &str| {
        let (Some(left), Some(right)) = (left, right) else {
            warnings.push(format!("{metric}_unavailable"));
            return None;
        };
        i64::try_from(i128::from(left) - i128::from(right))
            .inspect_err(|_| warnings.push(format!("{metric}_overflow")))
            .ok()
    };

    Delta {
        disk_reduction_bytes: subtract(
            before.allocated_bytes,
            after.allocated_bytes,
            "disk_reduction",
        ),
        volume_free_change_bytes: subtract(
            after.volume_free_bytes,
            before.volume_free_bytes,
            "volume_free_change",
        ),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Sample {
        Sample {
            volume_id: "volume-D".into(),
            file_id: 42,
            sampled_at: "2026-12-21T08:00:00Z".into(),
            allocated_bytes: Some(80 << 30),
            volume_free_bytes: Some(20 << 30),
        }
    }

    #[test]
    fn reclaim_deltas() {
        let before = sample();
        let after = Sample {
            sampled_at: "2026-12-21T08:10:00Z".into(),
            allocated_bytes: Some(68 << 30),
            volume_free_bytes: Some(29 << 30),
            ..before.clone()
        };
        let replaced = Sample {
            file_id: 43,
            ..after.clone()
        };

        let d = difference(&before, &after);
        assert_eq!(d.disk_reduction_bytes, Some(12_i64 << 30));
        assert_eq!(d.volume_free_change_bytes, Some(9_i64 << 30));
        assert!(d.warnings.is_empty());
        assert_eq!(
            difference(&after, &before).volume_free_change_bytes,
            Some(-(9_i64 << 30))
        );
        assert_eq!(
            difference(&after, &before).disk_reduction_bytes,
            Some(-(12_i64 << 30))
        );
        assert_eq!(difference(&before, &replaced).disk_reduction_bytes, None);

        let moved = Sample {
            volume_id: "volume-E".into(),
            ..after
        };
        for other in [replaced, moved] {
            let d = difference(&before, &other);
            assert_eq!(d.disk_reduction_bytes, None);
            assert_eq!(d.volume_free_change_bytes, None);
            assert_eq!(d.warnings, ["disk_identity_mismatch"]);
        }
    }

    #[test]
    fn reclaim_deltas_preserve_independent_observations() {
        let before = sample();
        let d = difference(&before, &before);
        assert_eq!(d.disk_reduction_bytes, Some(0));
        assert_eq!(d.volume_free_change_bytes, Some(0));
        assert!(d.warnings.is_empty());

        let partial = Sample {
            allocated_bytes: None,
            ..sample()
        };
        let d = difference(&before, &partial);
        assert_eq!(d.disk_reduction_bytes, None);
        assert_eq!(d.volume_free_change_bytes, Some(0));
        assert_eq!(d.warnings, ["disk_reduction_unavailable"]);

        let overflow = Sample {
            volume_free_bytes: Some(u64::MAX),
            ..sample()
        };
        let d = difference(&before, &overflow);
        assert_eq!(d.disk_reduction_bytes, Some(0));
        assert_eq!(d.volume_free_change_bytes, None);
        assert_eq!(d.warnings, ["volume_free_change_overflow"]);
    }
}
