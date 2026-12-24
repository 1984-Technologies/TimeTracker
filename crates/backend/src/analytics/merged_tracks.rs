use super::model::{ActivityInterval, ActivityLabel};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MergedTracks {
    pub apps: Vec<AppSpan>,
    pub classes: Vec<ClassSpan>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppSpan {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub app: Option<String>,
    pub hidden: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClassSpan {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub label: ActivityLabel,
    pub corrected: bool,
}
fn bridge(end: OffsetDateTime, start: OffsetDateTime) -> bool {
    start == end
}
fn app_join(items: &mut Vec<AppSpan>, item: AppSpan) {
    if let Some(last) = items.last_mut()
        && last.end == item.start
        && last.app == item.app
        && last.hidden == item.hidden
    {
        last.end = item.end;
    } else {
        items.push(item);
    }
}
fn class_join(items: &mut Vec<ClassSpan>, item: ClassSpan) {
    if let Some(last) = items.last_mut()
        && last.end == item.start
        && last.label == item.label
        && last.corrected == item.corrected
    {
        last.end = item.end;
    } else {
        items.push(item);
    }
}
pub fn merge(intervals: &[ActivityInterval]) -> MergedTracks {
    let mut initial = Vec::new();
    for i in intervals {
        app_join(
            &mut initial,
            AppSpan {
                start: i.start,
                end: i.end,
                app: i.app.clone(),
                hidden: i.is_idle || i.label == ActivityLabel::Idle,
            },
        );
    }
    let mut apps: Vec<AppSpan> = Vec::new();
    let mut classes: Vec<ClassSpan> = Vec::new();
    let mut index = 0;
    let mut previous_corrected = false;
    for app in initial {
        let brief = apps.last().is_some_and(|p| {
            !p.hidden
                && !app.hidden
                && bridge(p.end, app.start)
                && app.end - app.start < Duration::seconds(5)
        });
        if let Some(previous) = apps.last_mut().filter(|_| brief) {
            previous.end = app.end;
        } else {
            app_join(&mut apps, app.clone());
        }
        while index < intervals.len() && intervals[index].start < app.end {
            let i = &intervals[index];
            index += 1;
            let corrected = i.corrected_label.is_some() || i.app_rule_label.is_some();
            let label = if i.is_idle {
                ActivityLabel::Idle
            } else if brief
                && !i.is_idle
                && i.label != ActivityLabel::Idle
                && !previous_corrected
                && !corrected
                && classes
                    .last()
                    .is_some_and(|p| p.end == i.start && p.label != ActivityLabel::Idle)
            {
                classes
                    .last()
                    .map(|p| p.label)
                    .unwrap_or(i.corrected_label.unwrap_or(i.label))
            } else {
                i.corrected_label.unwrap_or(i.label)
            };
            class_join(
                &mut classes,
                ClassSpan {
                    start: i.start,
                    end: i.end,
                    label,
                    corrected,
                },
            );
            previous_corrected = corrected;
        }
    }
    let mut merged: Vec<ClassSpan> = Vec::new();
    for item in classes {
        if let Some(p) = merged.last_mut()
            && bridge(p.end, item.start)
        {
            p.end = item.start;
            if item.end - item.start < Duration::milliseconds(1500)
                && !item.corrected
                && !p.corrected
                && item.label != ActivityLabel::Idle
                && p.label != ActivityLabel::Idle
            {
                p.end = item.end;
                continue;
            }
        }
        class_join(&mut merged, item);
    }
    MergedTracks {
        apps,
        classes: merged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn interval(start: i64, end: i64, app: &str, label: ActivityLabel) -> ActivityInterval {
        ActivityInterval {
            start: OffsetDateTime::from_unix_timestamp(start).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(end).unwrap(),
            app: Some(app.into()),
            project: None,
            label,
            is_idle: false,
            rule_label: label,
            embedding_label: None,
            tab_observation: None,
            tab_title: None,
            tab_domain: None,
            corrected_label: None,
            app_rule_label: None,
        }
    }
    #[test]
    fn folds_brief_app_and_keeps_raw_unchanged() {
        let raw = vec![
            interval(0, 10, "editor", ActivityLabel::DeepWork),
            interval(10, 12, "music", ActivityLabel::Distraction),
            interval(12, 20, "editor", ActivityLabel::DeepWork),
        ];
        let original = raw.clone();
        let result = merge(&raw);
        assert_eq!(raw, original);
        assert_eq!(result.apps.len(), 1);
        assert_eq!(result.classes.len(), 1);
        assert_eq!(result.classes[0].label, ActivityLabel::DeepWork);
        assert_eq!(result.classes[0].end.unix_timestamp(), 20);
    }
    #[test]
    fn folds_only_contiguous_visible_apps_shorter_than_five_seconds() {
        let mut idle = interval(19, 20, "idle", ActivityLabel::Idle);
        idle.is_idle = true;
        let tracks = merge(&[
            interval(0, 10, "editor", ActivityLabel::DeepWork),
            interval(10, 14, "music", ActivityLabel::Distraction),
            interval(14, 19, "chat", ActivityLabel::Communication),
            idle,
            interval(20, 21, "mail", ActivityLabel::Communication),
            interval(22, 23, "browser", ActivityLabel::DeepWork),
        ]);
        assert_eq!(
            tracks
                .apps
                .iter()
                .map(|span| (
                    span.app.as_deref(),
                    span.start.unix_timestamp(),
                    span.end.unix_timestamp()
                ))
                .collect::<Vec<_>>(),
            vec![
                (Some("editor"), 0, 14),
                (Some("chat"), 14, 19),
                (Some("idle"), 19, 20),
                (Some("mail"), 20, 21),
                (Some("browser"), 22, 23)
            ]
        );
    }
    #[test]
    fn preserves_long_gap_and_explicit_correction() {
        let mut corrected = interval(10, 12, "browser", ActivityLabel::Uncategorized);
        corrected.corrected_label = Some(ActivityLabel::DeepWork);
        let raw = vec![
            interval(0, 10, "editor", ActivityLabel::Uncategorized),
            corrected,
            interval(14, 20, "editor", ActivityLabel::Communication),
        ];
        let result = merge(&raw);
        assert_eq!(result.classes.len(), 3);
        assert!(result.classes[1].corrected);
        assert_eq!(result.classes[2].start.unix_timestamp(), 14);
    }
    #[test]
    fn preserves_short_idle_gap_and_corrected_interval() {
        let mut first = interval(0, 10, "editor", ActivityLabel::DeepWork);
        first.end += Duration::milliseconds(500);
        let mut idle = interval(10, 11, "editor", ActivityLabel::DeepWork);
        idle.start = first.end;
        idle.is_idle = true;
        let mut corrected = interval(11, 12, "music", ActivityLabel::Distraction);
        corrected.end = corrected.start + Duration::milliseconds(500);
        corrected.corrected_label = Some(ActivityLabel::Distraction);
        let next = interval(13, 20, "editor", ActivityLabel::DeepWork);
        let tracks = merge(&[first, idle, corrected, next]);
        assert!(
            tracks
                .classes
                .iter()
                .any(|c| c.label == ActivityLabel::Idle)
        );
        assert!(
            tracks
                .classes
                .iter()
                .any(|c| c.corrected && c.label == ActivityLabel::Distraction)
        );
        assert_eq!(tracks.classes.last().unwrap().start.unix_timestamp(), 13);
    }
}
