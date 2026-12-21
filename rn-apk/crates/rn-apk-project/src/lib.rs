//! Static React Native analysis, digest-bound two-step planning, snapshots, and
//! the JavaScript/Metro stages used by the P1–P10 compat pipeline.

pub mod analyzer;
pub mod js;
pub mod model;
pub mod planner;
pub mod snapshot;

pub use analyzer::ProjectAnalyzer;
pub use model::{BootstrapPlan, DraftPlan, FinalPlan, ProbedAndroidFacts, ProjectFacts};
pub use planner::{PlanOptions, Planner};
