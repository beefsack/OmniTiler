use super::super::runner::{
    run_execute_apply, run_execute_restore, run_load, run_plan_apply, run_plan_restore,
};
use super::*;
use std::sync::Mutex;
use tiler_core::shortcuts::ConflictReport;
use tiler_settings::host_backend::{ApplyOutcome, ShortcutBackendError, ShortcutHostBackend};

#[derive(Clone, Copy, PartialEq)]
enum FakeMode {
    Ok,
    Stale,
    Fail,
}

struct FakeShortcuts {
    log: Mutex<Vec<&'static str>>,
    current: Mutex<ShortcutSettings>,
    /// When set, `plan_apply` rewrites the persisted settings to this
    /// value mid-planning, simulating a concurrent writer.
    drift_on_plan: Mutex<Option<ShortcutSettings>>,
    apply_mode: FakeMode,
    restore_mode: FakeMode,
    load_mode: FakeMode,
}

fn fake_error(mode: FakeMode) -> ShortcutBackendError {
    match mode {
        FakeMode::Stale => ShortcutBackendError::StaleSnapshot,
        FakeMode::Fail => ShortcutBackendError::Backend(Box::new(std::io::Error::other("boom"))),
        FakeMode::Ok => unreachable!("no error in Ok mode"),
    }
}

impl FakeShortcuts {
    fn new(current: ShortcutSettings) -> Self {
        Self {
            log: Mutex::new(Vec::new()),
            current: Mutex::new(current),
            drift_on_plan: Mutex::new(None),
            apply_mode: FakeMode::Ok,
            restore_mode: FakeMode::Ok,
            load_mode: FakeMode::Ok,
        }
    }
}

impl ShortcutHostBackend for FakeShortcuts {
    fn capabilities(&self) -> ShortcutHostCapabilities {
        self.log.lock().unwrap().push("capabilities");
        capabilities()
    }

    fn load_current(&self) -> Result<ShortcutSettings, ShortcutBackendError> {
        self.log.lock().unwrap().push("load_current");
        match self.load_mode {
            FakeMode::Ok => Ok(self.current.lock().unwrap().clone()),
            mode => Err(fake_error(mode)),
        }
    }

    fn probe_conflicts(
        &self,
        _resolved: &ResolvedKeymap,
    ) -> Result<ConflictReport, ShortcutBackendError> {
        self.log.lock().unwrap().push("probe_conflicts");
        Ok(ConflictReport {
            conflicts: Vec::new(),
            probe_complete: true,
            unavailable_reason: None,
            active_host_overrides: 0,
        })
    }

    fn plan_apply(&self, _state: &ShortcutSettings) -> Result<ApplyPlan, ShortcutBackendError> {
        self.log.lock().unwrap().push("plan_apply");
        if let Some(drift) = self.drift_on_plan.lock().unwrap().take() {
            *self.current.lock().unwrap() = drift;
        }
        Ok(apply_plan(Vec::new()))
    }

    fn execute_apply(&self, _plan: &ApplyPlan) -> Result<ApplyOutcome, ShortcutBackendError> {
        self.log.lock().unwrap().push("execute_apply");
        match self.apply_mode {
            FakeMode::Ok => Ok(ApplyOutcome {
                applied_actions: 1,
                host_writes: 0,
                summary: "done".to_owned(),
            }),
            mode => Err(fake_error(mode)),
        }
    }

    fn plan_restore(&self) -> Result<RestorePlan, ShortcutBackendError> {
        self.log.lock().unwrap().push("plan_restore");
        Ok(restore_plan())
    }

    fn execute_restore(&self, _plan: &RestorePlan) -> Result<ApplyOutcome, ShortcutBackendError> {
        self.log.lock().unwrap().push("execute_restore");
        match self.restore_mode {
            FakeMode::Ok => Ok(ApplyOutcome {
                applied_actions: 1,
                host_writes: 0,
                summary: "restored".to_owned(),
            }),
            mode => Err(fake_error(mode)),
        }
    }

    fn restore_all_for_uninstall(&self) -> Result<ApplyOutcome, ShortcutBackendError> {
        self.log.lock().unwrap().push("restore_all");
        Ok(ApplyOutcome {
            applied_actions: 0,
            host_writes: 0,
            summary: String::new(),
        })
    }
}

#[test]
fn runner_plan_rechecks_baseline_and_refuses_stale_baseline() {
    let baseline = settings();
    let current = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    let fake = FakeShortcuts::new(current.clone());
    match run_plan_apply(&fake, &baseline, &settings()) {
        PlanApplyOutcome::BaselineChanged { settings, .. } => assert_eq!(settings, current),
        other => panic!("expected BaselineChanged, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        ["load_current", "capabilities"],
        "no plan is computed from a stale baseline"
    );
}

#[test]
fn runner_plan_runs_after_baseline_recheck() {
    let fake = FakeShortcuts::new(settings());
    match run_plan_apply(&fake, &settings(), &settings()) {
        PlanApplyOutcome::Ready(_) => {}
        other => panic!("expected Ready, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        ["load_current", "plan_apply", "load_current"]
    );
}

#[test]
fn runner_execute_success_reads_current_after_apply() {
    let persisted = ShortcutSettings {
        profile: ShortcutProfile::Hyprland,
        ..settings()
    };
    let fake = FakeShortcuts::new(persisted.clone());
    match run_execute_apply(&fake, &apply_plan(Vec::new())) {
        ExecuteOutcome::Applied {
            settings, summary, ..
        } => {
            assert_eq!(settings, persisted);
            assert_eq!(summary, "done");
        }
        other => panic!("expected Applied, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        ["execute_apply", "load_current", "capabilities"]
    );
}

#[test]
fn runner_execute_stale_is_typed_and_reads_nothing() {
    let mut fake = FakeShortcuts::new(settings());
    fake.apply_mode = FakeMode::Stale;
    assert_eq!(
        run_execute_apply(&fake, &apply_plan(Vec::new())),
        ExecuteOutcome::Stale
    );
    assert_eq!(fake.log.lock().unwrap().as_slice(), ["execute_apply"]);
}

#[test]
fn runner_restore_plan_and_execute_read_current() {
    let persisted = settings();
    let fake = FakeShortcuts::new(persisted.clone());
    match run_plan_restore(&fake) {
        PlanRestoreOutcome::Ready(plan) => assert_eq!(plan.preserved_external_edits.len(), 1),
        other => panic!("expected Ready, got {other:?}"),
    }
    match run_execute_restore(&fake, &restore_plan()) {
        ExecuteOutcome::Applied {
            settings, summary, ..
        } => {
            assert_eq!(settings, persisted);
            assert_eq!(summary, "restored");
        }
        other => panic!("expected Applied, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        [
            "plan_restore",
            "execute_restore",
            "load_current",
            "capabilities"
        ]
    );
}

#[test]
fn runner_load_reads_current_settings_and_capabilities() {
    let current = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    let fake = FakeShortcuts::new(current.clone());
    match run_load(&fake) {
        LoadOutcome::Ready { settings, .. } => assert_eq!(settings, current),
        other => panic!("expected Ready, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        ["load_current", "capabilities"]
    );
}

#[test]
fn runner_load_failure_skips_capabilities() {
    let mut fake = FakeShortcuts::new(settings());
    fake.load_mode = FakeMode::Fail;
    match run_load(&fake) {
        LoadOutcome::Failed(message) => assert!(message.contains("boom"), "{message}"),
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(fake.log.lock().unwrap().as_slice(), ["load_current"]);
}

#[test]
fn runner_post_execute_reread_failure_is_failed_outcome() {
    // Executes succeed; only the reread fails, so the outcome must say so.
    let mut backend = FakeShortcuts::new(settings());
    backend.load_mode = FakeMode::Fail;
    let ExecuteOutcome::Failed(message) = run_execute_apply(&backend, &apply_plan(Vec::new()))
    else {
        panic!("expected failure");
    };
    assert!(message.contains("could not be reread"), "{message}");
    assert_eq!(
        backend.log.lock().unwrap().as_slice(),
        ["execute_apply", "load_current"]
    );

    let mut backend = FakeShortcuts::new(settings());
    backend.load_mode = FakeMode::Fail;
    let ExecuteOutcome::Failed(message) = run_execute_restore(&backend, &restore_plan()) else {
        panic!("expected failure");
    };
    assert!(message.contains("could not be reread"), "{message}");
    assert_eq!(
        backend.log.lock().unwrap().as_slice(),
        ["execute_restore", "load_current"]
    );
}

#[test]
fn runner_plan_drift_during_planning_withholds_plan() {
    let baseline = settings();
    let drifted = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    let fake = FakeShortcuts::new(baseline.clone());
    *fake.drift_on_plan.lock().unwrap() = Some(drifted.clone());
    match run_plan_apply(&fake, &baseline, &settings()) {
        PlanApplyOutcome::BaselineChanged { settings, .. } => assert_eq!(settings, drifted),
        other => panic!("expected BaselineChanged, got {other:?}"),
    }
    assert_eq!(
        fake.log.lock().unwrap().as_slice(),
        ["load_current", "plan_apply", "load_current", "capabilities"],
        "a plan computed mid-drift is withheld, never published"
    );
}

#[test]
fn runner_execute_backend_error_warns_partial_writes() {
    // A non-stale backend failure mid-execute may have written part
    // of the change before failing; the failure must say so instead
    // of implying nothing happened.
    let mut backend = FakeShortcuts::new(settings());
    backend.apply_mode = FakeMode::Fail;
    let ExecuteOutcome::Failed(message) = run_execute_apply(&backend, &apply_plan(Vec::new()))
    else {
        panic!("expected failure");
    };
    assert!(
        message.contains("Part of it may already be applied"),
        "{message}"
    );

    let mut backend = FakeShortcuts::new(settings());
    backend.restore_mode = FakeMode::Fail;
    let ExecuteOutcome::Failed(message) = run_execute_restore(&backend, &restore_plan()) else {
        panic!("expected failure");
    };
    assert!(
        message.contains("Part of it may already be applied"),
        "{message}"
    );
}
