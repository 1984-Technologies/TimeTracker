use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use serde::Deserialize;
use timetracker_model::EMBEDDING_GEMMA_2_DIMENSIONS;

use super::model::{ActivityCategory, ActivityLabel, TabCorrection, TabObservation, WorkContext};

const PERSONAL_THRESHOLD: f64 = 0.65;

#[derive(Clone, Deserialize)]
struct ActivityHead {
    labels: [String; 4],
    threshold: f64,
    weights: [Vec<f64>; 4],
    bias: [f64; 4],
}

static HEAD: LazyLock<ActivityHead> = LazyLock::new(|| {
    let head: ActivityHead = serde_json::from_str(include_str!("activity_head.json"))
        .expect("bundled Gemma 2 activity head must be valid");
    assert_eq!(
        head.labels,
        ["deep_work", "communication", "distraction", "uncategorized"]
    );
    assert!((0.0..=1.0).contains(&head.threshold));
    assert!(
        head.weights
            .iter()
            .all(|row| row.len() == EMBEDDING_GEMMA_2_DIMENSIONS)
    );
    head
});

pub(super) fn classify(embedding: &[i16]) -> Option<ActivityCategory> {
    HEAD.predict(embedding)
        .map(|(best, confidence)| classify_score(best, confidence, HEAD.threshold))
}

fn normalize(vector: &[i16]) -> Option<Vec<f64>> {
    if vector.len() != EMBEDDING_GEMMA_2_DIMENSIONS {
        return None;
    }
    let norm = vector
        .iter()
        .map(|&value| f64::from(value).powi(2))
        .sum::<f64>()
        .sqrt();
    (norm > 0.0).then(|| {
        vector
            .iter()
            .map(|&value| f64::from(value) / norm)
            .collect()
    })
}

impl ActivityHead {
    fn probabilities(&self, embedding: &[f64]) -> [f64; 4] {
        let logits: [f64; 4] = std::array::from_fn(|category| {
            self.bias[category]
                + self.weights[category]
                    .iter()
                    .zip(embedding)
                    .map(|(weight, value)| weight * value)
                    .sum::<f64>()
        });
        let max = logits.into_iter().fold(f64::NEG_INFINITY, f64::max);
        let exp = logits.map(|logit| (logit - max).exp());
        let sum: f64 = exp.iter().sum();
        exp.map(|value| value / sum)
    }

    fn predict(&self, embedding: &[i16]) -> Option<(usize, f64)> {
        if embedding.len() != EMBEDDING_GEMMA_2_DIMENSIONS {
            return None;
        }
        let norm = embedding
            .iter()
            .map(|&value| f64::from(value).powi(2))
            .sum::<f64>()
            .sqrt();
        if norm <= 0.0 {
            return None;
        }
        let mut normalized = [0.0_f64; EMBEDDING_GEMMA_2_DIMENSIONS];
        for (dst, &value) in normalized.iter_mut().zip(embedding) {
            *dst = f64::from(value) / norm;
        }
        let probabilities = self.probabilities(&normalized);
        let mut best = 0;
        for category in 1..probabilities.len() {
            if probabilities[category] > probabilities[best] {
                best = category;
            }
        }
        Some((best, probabilities[best]))
    }
}

fn classify_score(best: usize, confidence: f64, threshold: f64) -> ActivityCategory {
    if confidence < threshold {
        return ActivityCategory::Uncategorized;
    }
    match best {
        0 => ActivityCategory::DeepWork { project: None },
        1 => ActivityCategory::Communication,
        2 => ActivityCategory::Distraction,
        _ => ActivityCategory::Uncategorized,
    }
}

#[derive(Default)]
pub(super) struct Calibration {
    corrections: HashMap<TabObservation, ActivityLabel>,
    head: Option<ActivityHead>,
}

impl Calibration {
    pub fn from_corrections(corrections: Vec<TabCorrection>) -> Self {
        let mut seen = HashSet::new();
        let examples: Vec<_> = corrections
            .iter()
            .filter_map(|item| {
                let label = match item.label {
                    ActivityLabel::DeepWork => 0,
                    ActivityLabel::Communication => 1,
                    ActivityLabel::Distraction => 2,
                    ActivityLabel::Uncategorized => 3,
                    ActivityLabel::Idle => return None,
                };
                if !seen.insert(item.embedding.as_slice()) {
                    return None;
                }
                Some((normalize(&item.embedding)?, label))
            })
            .collect();
        let head =
            if examples.len() >= 8 && examples.iter().any(|(_, label)| *label != examples[0].1) {
                Some(fit(&examples))
            } else {
                None
            };
        Self {
            corrections: corrections
                .into_iter()
                .map(|item| (item.observation, item.label))
                .collect(),
            head,
        }
    }

    pub fn correction(&self, context: &WorkContext) -> Option<ActivityLabel> {
        self.corrections.get(&context.tab_observation?).copied()
    }

    pub fn personal_prediction(&self, context: &WorkContext) -> Option<ActivityCategory> {
        let head = self.head.as_ref()?;
        let (best, confidence) = head.predict(&context.embedding_gemma_2)?;
        (confidence >= head.threshold).then(|| classify_score(best, confidence, head.threshold))
    }

    pub fn manual_category(&self, context: &WorkContext) -> Option<ActivityCategory> {
        self.correction(context)?.category()
    }
}

fn fit(examples: &[(Vec<f64>, usize)]) -> ActivityHead {
    // Fit multinomial logistic regression, penalizing drift from the shared weights.
    let mut head = HEAD.clone();
    head.threshold = PERSONAL_THRESHOLD;
    let step = 0.8 / examples.len() as f64;
    for _ in 0..20 {
        let mut gradients: [Vec<f64>; 4] =
            std::array::from_fn(|_| vec![0.0; EMBEDDING_GEMMA_2_DIMENSIONS]);
        let mut bias_gradients = [0.0; 4];
        for (embedding, target) in examples {
            let probabilities = head.probabilities(embedding);
            for (class, gradient) in gradients.iter_mut().enumerate() {
                let error = probabilities[class] - f64::from(class == *target);
                bias_gradients[class] += error;
                for (weight_gradient, value) in gradient.iter_mut().zip(embedding) {
                    *weight_gradient += error * value;
                }
            }
        }
        for (class, gradient) in gradients.iter().enumerate() {
            head.bias[class] -=
                step * bias_gradients[class] + 0.08 * (head.bias[class] - HEAD.bias[class]);
            for ((weight, baseline), gradient) in head.weights[class]
                .iter_mut()
                .zip(&HEAD.weights[class])
                .zip(gradient)
            {
                *weight -= step * gradient + 0.08 * (*weight - baseline);
            }
        }
    }
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_head_learns_from_distinct_corrections_without_changing_shared_scores() {
        use timetracker_model::{DeviceId, EventId};
        use uuid::Uuid;

        let examples: Vec<_> = (0..8)
            .map(|i| {
                let mut embedding = vec![0; EMBEDDING_GEMMA_2_DIMENSIONS];
                embedding[0] = if i < 4 { 20_000 } else { -20_000 };
                embedding[i + 1] = 100;
                TabCorrection {
                    observation: TabObservation {
                        device_id: DeviceId(Uuid::nil()),
                        event_id: EventId(Uuid::new_v4()),
                    },
                    label: if i < 4 {
                        ActivityLabel::Communication
                    } else {
                        ActivityLabel::Distraction
                    },
                    embedding,
                }
            })
            .collect();
        let vector = normalize(&examples[0].embedding).unwrap();
        let baseline = HEAD.probabilities(&vector);
        let calibration = Calibration::from_corrections(examples);
        let personal = calibration.head.unwrap().probabilities(&vector);
        assert!(personal[1] > baseline[1]);
        assert!(personal[1] > personal[2]);
        assert_eq!(HEAD.probabilities(&vector), baseline);
    }

    #[test]
    fn activity_head_loads_and_abstains_on_missing_or_uncertain_input() {
        let threshold = HEAD.threshold;
        assert_eq!(classify(&[]), None);
        assert_eq!(classify(&[0; EMBEDDING_GEMMA_2_DIMENSIONS]), None);
        let representative: Vec<_> = HEAD.weights[0]
            .iter()
            .map(|weight| (weight * 1000.0).round() as i16)
            .collect();
        assert_eq!(
            classify(&representative),
            Some(ActivityCategory::DeepWork { project: None })
        );
        assert_eq!(
            classify_score(0, 0.4, threshold),
            ActivityCategory::Uncategorized
        );
        assert_eq!(
            classify_score(2, 0.99, threshold),
            ActivityCategory::Distraction
        );
    }

    #[test]
    fn timeline_preserves_embedding_results_that_differ_from_the_effective_label() {
        use super::super::{
            activity_intervals,
            model::{ActivityLabel, ActivitySegment, WorkContext},
        };
        use time::{Duration, OffsetDateTime};

        let embedding: Vec<_> = HEAD.weights[0]
            .iter()
            .map(|weight| (weight * 1000.0).round() as i16)
            .collect();
        let start = OffsetDateTime::UNIX_EPOCH;
        let boundary = start + Duration::seconds(10);
        let first = ActivitySegment {
            start,
            end: boundary,
            is_idle: false,
            context: Some(WorkContext {
                app_id: "firefox".into(),
                window_title: None,
                browser_domain: Some("zoom.us".into()),
                browser_window_id: None,
                browser_tab_id: None,
                browser_title: None,
                tab_observation: None,
                embedding_gemma_2: embedding.into(),
            }),
            category: ActivityCategory::Communication,
            buckets: vec![],
        };
        use super::super::{
            ActivityClassifier, ClassifierMode, EmbeddingPredictionCache, ReportClassifier,
            classifier::RuleBasedClassifier,
        };
        let calibration = Calibration::default();
        let app_rules = HashMap::new();
        let cache = EmbeddingPredictionCache::default();
        let classifier = ReportClassifier {
            mode: ClassifierMode::default(),
            rules: &RuleBasedClassifier,
            calibration: &calibration,
            app_rules: &app_rules,
            cache: &cache,
        };
        assert_eq!(
            classifier.classify(first.context.as_ref().unwrap()),
            ActivityCategory::DeepWork { project: None }
        );
        assert_eq!(
            ReportClassifier {
                mode: ClassifierMode::Rules,
                ..classifier
            }
            .classify(first.context.as_ref().unwrap()),
            ActivityCategory::Communication
        );
        let mut next = first.clone();
        next.start = boundary;
        next.end = boundary + Duration::seconds(10);
        next.context.as_mut().unwrap().embedding_gemma_2 = Default::default();

        let mut undecided = next.clone();
        undecided.start = next.end;
        undecided.end += Duration::seconds(10);
        let mut sparse = [0; EMBEDDING_GEMMA_2_DIMENSIONS];
        sparse[0] = i16::MAX;
        undecided.context.as_mut().unwrap().embedding_gemma_2 = sparse.into();

        let mut corrected_context = first.context.clone().unwrap();
        let observation = TabObservation {
            device_id: timetracker_model::DeviceId(uuid::Uuid::nil()),
            event_id: timetracker_model::EventId(uuid::Uuid::nil()),
        };
        let rule = HashMap::from([("firefox".into(), ActivityLabel::Distraction)]);
        let correction = Calibration::from_corrections(vec![TabCorrection {
            observation,
            label: ActivityLabel::Communication,
            embedding: vec![],
        }]);
        for mode in [ClassifierMode::Embeddings, ClassifierMode::Rules] {
            let classifier = ReportClassifier {
                mode,
                rules: &RuleBasedClassifier,
                calibration: &correction,
                app_rules: &rule,
                cache: &cache,
            };
            corrected_context.tab_observation = None;
            assert_eq!(
                classifier.classify(&corrected_context),
                ActivityCategory::Distraction
            );
            corrected_context.tab_observation = Some(observation);
            assert_eq!(
                classifier.classify(&corrected_context),
                ActivityCategory::Communication
            );
        }

        let intervals = activity_intervals(&[first, next, undecided], &calibration, &app_rules);
        assert_eq!(intervals.len(), 3);
        assert_eq!(intervals[0].label, ActivityLabel::Communication);
        assert_eq!(intervals[0].rule_label, ActivityLabel::Communication);
        assert_eq!(intervals[0].embedding_label, Some(ActivityLabel::DeepWork));
        assert_eq!(intervals[1].embedding_label, None);
        assert_eq!(
            intervals[2].embedding_label,
            Some(ActivityLabel::Uncategorized)
        );
    }

    #[test]
    fn stack_normalized_predict_matches_vec_normalize_bit_for_bit() {
        assert_eq!(HEAD.predict(&[]), None);
        assert_eq!(HEAD.predict(&[0; EMBEDDING_GEMMA_2_DIMENSIONS]), None);
        assert_eq!(HEAD.predict(&[1; EMBEDDING_GEMMA_2_DIMENSIONS - 1]), None);

        let sample: Vec<i16> = (0..EMBEDDING_GEMMA_2_DIMENSIONS)
            .map(|i| ((i as i32 * 37) % 1000 - 500) as i16)
            .collect();
        let vec_norm = normalize(&sample).unwrap();
        let probs = HEAD.probabilities(&vec_norm);
        let mut expected_best = 0;
        for c in 1..probs.len() {
            if probs[c] > probs[expected_best] {
                expected_best = c;
            }
        }
        let (actual_best, actual_prob) = HEAD.predict(&sample).unwrap();
        assert_eq!(actual_best, expected_best);
        assert_eq!(actual_prob.to_bits(), probs[expected_best].to_bits());
    }
}
