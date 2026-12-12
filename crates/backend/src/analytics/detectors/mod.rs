pub mod browser;
pub mod cadence;
pub mod kinematics;

use std::sync::Arc;

pub use browser::BrowserBehaviorDetector;
pub use cadence::BucketCadenceDetector;
pub use kinematics::FittsKinematicDetector;

use super::ports::AuthenticityDetector;

/// Возвращает стандартный набор независимых детекторов достоверности.
pub fn default_detectors() -> Vec<Arc<dyn AuthenticityDetector>> {
    vec![
        Arc::new(BucketCadenceDetector::default()),
        Arc::new(FittsKinematicDetector::default()),
        Arc::new(BrowserBehaviorDetector::default()),
    ]
}
