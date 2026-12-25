pub mod browser;
pub mod cadence;
pub mod evidence;
pub mod kinematics;

use std::sync::Arc;

pub use browser::BrowserBehaviorDetector;
pub use cadence::BucketCadenceDetector;
pub use evidence::{AggregationStrategy, ConfidenceConfig};
pub use kinematics::FittsKinematicDetector;

use super::{model::AnomalyFlag, ports::AuthenticityDetector};

/// Возвращает стандартный набор независимых детекторов достоверности.
pub fn default_detectors() -> Vec<Arc<dyn AuthenticityDetector>> {
    default_detectors_with_config(ConfidenceConfig::default())
}

/// Возвращает стандартный набор детекторов с единым сквозным [`ConfidenceConfig`].
pub fn default_detectors_with_config(
    config: ConfidenceConfig,
) -> Vec<Arc<dyn AuthenticityDetector>> {
    vec![
        Arc::new(BucketCadenceDetector {
            config: config.clone(),
            ..Default::default()
        }),
        Arc::new(FittsKinematicDetector {
            config: config.clone(),
            ..Default::default()
        }),
        Arc::new(BrowserBehaviorDetector {
            config,
            ..Default::default()
        }),
    ]
}

pub(super) fn mean_and_std(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variance = values
        .iter()
        .map(|v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    (mean, variance.sqrt())
}

/// Объединяет перекрывающиеся или смежные окна с одинаковым кодом аномалии в единый интервал.
pub(super) fn merge_overlapping_flags(mut flags: Vec<AnomalyFlag>) -> Vec<AnomalyFlag> {
    if flags.is_empty() {
        return flags;
    }

    flags.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.start.cmp(&b.start)));

    let mut merged: Vec<AnomalyFlag> = Vec::with_capacity(flags.len());
    for flag in flags {
        if let Some(last) = merged.last_mut()
            && last.code == flag.code
            && flag.start <= last.end
        {
            if flag.end > last.end {
                last.end = flag.end;
            }
            last.description = flag.description;
            continue;
        }
        merged.push(flag);
    }

    merged.sort_by_key(|f| (f.start, f.code.clone()));
    merged
}
