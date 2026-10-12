use serde::{Deserialize, Serialize};

/// High-level migration workflow. Destructive phases require explicit CLI approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Discover,
    Plan,
    Backup,
    VerifyBackup,
    Stage,
    TestIsolate,
    PrepareConfigs,
    Rehearse,
    Cutover,
    Rollback,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Discover => "Discover",
            Phase::Plan => "Plan",
            Phase::Backup => "Backup",
            Phase::VerifyBackup => "Verify backup",
            Phase::Stage => "Stage new XAMPP",
            Phase::TestIsolate => "Isolated test",
            Phase::PrepareConfigs => "Prepare configs",
            Phase::Rehearse => "Rehearse",
            Phase::Cutover => "Cutover",
            Phase::Rollback => "Rollback",
        }
    }

    /// Phases that may change disks, services, or databases when implemented.
    pub fn is_destructive(self) -> bool {
        matches!(
            self,
            Phase::Backup
                | Phase::Stage
                | Phase::TestIsolate
                | Phase::PrepareConfigs
                | Phase::Cutover
                | Phase::Rollback
        )
    }

    pub fn all() -> &'static [Phase] {
        &[
            Phase::Discover,
            Phase::Plan,
            Phase::Backup,
            Phase::VerifyBackup,
            Phase::Stage,
            Phase::TestIsolate,
            Phase::PrepareConfigs,
            Phase::Rehearse,
            Phase::Cutover,
            Phase::Rollback,
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStatus {
    pub current: Phase,
    pub completed: Vec<Phase>,
    pub blockers: Vec<String>,
}

impl WorkflowStatus {
    pub fn new() -> Self {
        Self {
            current: Phase::Discover,
            completed: Vec::new(),
            blockers: Vec::new(),
        }
    }

    pub fn advance_to(&mut self, next: Phase) {
        if !self.completed.contains(&self.current) {
            self.completed.push(self.current);
        }
        self.current = next;
    }
}

impl Default for WorkflowStatus {
    fn default() -> Self {
        Self::new()
    }
}
