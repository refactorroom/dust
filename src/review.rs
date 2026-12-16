use crate::{policy, DeleteMode, Plan, Recovery, Target};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub struct CleanupPlan {
    items: Vec<Arc<Target>>,
    selected: Vec<bool>,
    mode: DeleteMode,
    // Each edit replaces the allocation. A live preview keeps its old token alive.
    revision: Arc<()>,
    revoked: Arc<AtomicBool>,
}
pub struct Preview {
    revision: Arc<()>,
    pub(crate) items: Vec<Arc<Target>>,
    bytes: u64,
    pub(crate) mode: DeleteMode,
}
pub struct ConfirmedPlan(pub(crate) Preview, pub(crate) Arc<AtomicBool>);
impl Preview {
    pub fn dry_results(&self) -> Vec<crate::CleanResult> {
        let mut seen = std::collections::HashSet::new();
        self.items()
            .map(|t| crate::CleanResult {
                target: t.path().unwrap().display().to_string(),
                category: t.category(),
                bytes: t
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .entries
                    .values()
                    .filter(|e| !e.dir && seen.insert(e.id))
                    .map(|e| e.len)
                    .sum(),
                status: crate::CleanStatus::DryRun,
            })
            .collect()
    }
    pub fn count(&self) -> usize {
        self.items.len()
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn mode(&self) -> DeleteMode {
        self.mode
    }
    pub fn items(&self) -> impl Iterator<Item = &Target> {
        self.items.iter().map(AsRef::as_ref)
    }
}
impl Plan {
    pub fn review(self, mode: DeleteMode) -> CleanupPlan {
        CleanupPlan::new(self.targets.into_iter().map(Arc::new).collect(), mode)
    }
}
impl CleanupPlan {
    pub fn new(items: Vec<Arc<Target>>, mode: DeleteMode) -> Self {
        let selected = items.iter().map(|t| t.selected()).collect();
        Self {
            items,
            selected,
            mode,
            revision: Arc::new(()),
            revoked: Arc::default(),
        }
    }
    pub fn items(&self) -> &[Arc<Target>] {
        &self.items
    }
    fn invalidate(&mut self) {
        self.revoked.store(true, Ordering::Release);
        self.revoked = Arc::default();
        self.revision = Arc::new(());
    }
    pub fn set_mode(&mut self, mode: DeleteMode) {
        if self.mode != mode {
            self.mode = mode;
            self.invalidate();
            for (item, selected) in self.items.iter().zip(&mut self.selected) {
                if item.recovery() == Recovery::Expensive {
                    *selected = false
                }
            }
        }
    }
    pub fn select(
        &mut self,
        index: usize,
        value: bool,
        individual: bool,
    ) -> Result<(), &'static str> {
        let t = self.items.get(index).ok_or("Unknown target")?;
        if value && (!t.selectable() || (!individual && t.recovery() == Recovery::Expensive)) {
            return Err("Blocked or individual review required");
        }
        if self.selected[index] != value {
            self.invalidate();
            self.selected[index] = value
        }
        Ok(())
    }
    pub fn preview(&self) -> Preview {
        let items: Vec<_> = self
            .items
            .iter()
            .zip(&self.selected)
            .filter(|(_, b)| **b)
            .map(|(t, _)| t.clone())
            .collect();
        Preview {
            revision: self.revision.clone(),
            bytes: policy::total(items.iter().map(AsRef::as_ref)),
            items,
            mode: self.mode,
        }
    }
    pub fn confirm(&mut self, p: &Preview) -> Result<ConfirmedPlan, &'static str> {
        if !Arc::ptr_eq(&self.revision, &p.revision)
            || p.count() == 0
            || self.mode == DeleteMode::DryRun
        {
            return Err("Empty, preview-only or stale review");
        }
        let mut paths = p.items().filter_map(Target::path).collect::<Vec<_>>();
        paths.sort();
        if paths.len() != p.count() || paths.windows(2).any(|w| w[1].starts_with(w[0])) {
            return Err("Overlapping or unverified targets");
        }
        let result = ConfirmedPlan(self.preview(), self.revoked.clone());
        self.revision = Arc::new(());
        Ok(result)
    }
}
