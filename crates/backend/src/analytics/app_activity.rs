use super::{ActivityInterval, merged_tracks::MergedTracks};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppActivity {
    pub buckets: Vec<AppActivityBucket>,
    pub totals: BTreeMap<String, u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppActivityBucket {
    pub start_ms: i64,
    pub durations_ms: BTreeMap<String, u64>,
}

/// Attribute measured active intervals to the app shown on the merged track.
/// Intersecting with raw active intervals preserves idle and collection gaps.
pub fn calculate(tracks: &MergedTracks, raw: &[ActivityInterval]) -> AppActivity {
    const BUCKET: i64 = 900_000;
    let mut buckets: BTreeMap<i64, BTreeMap<String, u64>> = BTreeMap::new();
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    for app in &tracks.apps {
        let Some(name) = app.app.as_ref().filter(|name| !name.is_empty()) else {
            continue;
        };
        if app.hidden {
            continue;
        }
        let first = raw.partition_point(|item| item.end <= app.start);
        for item in raw[first..]
            .iter()
            .take_while(|item| item.start < app.end)
            .filter(|item| !item.is_idle && item.label != super::ActivityLabel::Idle)
        {
            let start = app.start.max(item.start).unix_timestamp_nanos() / 1_000_000;
            let end = app.end.min(item.end).unix_timestamp_nanos() / 1_000_000;
            let (Ok(mut cursor), Ok(end)) = (i64::try_from(start), i64::try_from(end)) else {
                continue;
            };
            while cursor < end {
                let bucket = cursor.div_euclid(BUCKET) * BUCKET;
                let next = end.min(bucket + BUCKET);
                let duration = (next - cursor) as u64;
                *buckets
                    .entry(bucket)
                    .or_default()
                    .entry(name.clone())
                    .or_default() += duration;
                *totals.entry(name.clone()).or_default() += duration;
                cursor = next;
            }
        }
    }
    AppActivity {
        buckets: buckets
            .into_iter()
            .map(|(start_ms, durations_ms)| AppActivityBucket {
                start_ms,
                durations_ms,
            })
            .collect(),
        totals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::{
        ActivityInterval, ActivityLabel,
        merged_tracks::{AppSpan, MergedTracks},
    };
    use time::OffsetDateTime;
    fn at(seconds: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(seconds).unwrap()
    }
    fn interval(start: i64, end: i64, idle: bool) -> ActivityInterval {
        ActivityInterval {
            start: at(start),
            end: at(end),
            app: Some("editor".into()),
            project: None,
            label: ActivityLabel::DeepWork,
            is_idle: idle,
            rule_label: ActivityLabel::DeepWork,
            embedding_label: None,
            tab_observation: None,
            tab_title: None,
            tab_domain: None,
            corrected_label: None,
            app_rule_label: None,
        }
    }
    #[test]
    fn clips_merged_apps_to_observed_active_time_and_splits_buckets() {
        let tracks = MergedTracks {
            apps: vec![AppSpan {
                start: at(890),
                end: at(920),
                app: Some("editor".into()),
                hidden: false,
            }],
            classes: vec![],
        };
        let raw = vec![
            interval(890, 905, false),
            interval(905, 910, true),
            interval(915, 920, false),
        ];
        let data = calculate(&tracks, &raw);
        assert_eq!(data.totals["editor"], 20_000);
        assert_eq!(data.buckets[0].durations_ms["editor"], 10_000);
        assert_eq!(data.buckets[1].durations_ms["editor"], 10_000);
    }
}
