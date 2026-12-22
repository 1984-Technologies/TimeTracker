use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use reqwest::{Client, Url};
use serde::Deserialize;
use timetracker_model::{EMBEDDING_GEMMA_2_DIMENSIONS, Observation, ObservationKind};
use tokio::process::Child;

use crate::ClientError;

pub(super) const MODEL: &str = "embeddinggemma-2";

pub(crate) struct TabEmbedder {
    pub(super) client: Client,
    pub(super) endpoint: Url,
    pub(super) key: Option<String>,
    pub(super) browser_sessions: AtomicUsize,
    pub(super) slots: tokio::sync::Semaphore,
    pub(super) _process: Option<Child>,
}

pub(crate) struct EnabledEmbeddings(pub Arc<TabEmbedder>);

impl EnabledEmbeddings {
    pub fn new(model: Arc<TabEmbedder>) -> Self {
        model.browser_sessions.fetch_add(1, Ordering::AcqRel);
        Self(model)
    }
}

impl Drop for EnabledEmbeddings {
    fn drop(&mut self) {
        self.0.browser_sessions.fetch_sub(1, Ordering::AcqRel);
    }
}

impl TabEmbedder {
    pub fn input(observation: &Observation) -> Option<String> {
        let (title, domain) = match &observation.kind {
            ObservationKind::ActiveBrowserTabChanged { title, domain, .. }
            | ObservationKind::ActiveBrowserTabTitleChanged { title, domain, .. } => (
                title.as_deref().unwrap_or("").trim(),
                domain.as_deref().unwrap_or(""),
            ),
            _ => return None,
        };
        if title.is_empty() && domain.is_empty() {
            return None;
        }
        let title: String = title.chars().take(320).collect();
        Some(format!(
            "task: classification | query: Website: {domain}\nPage title: {title}"
        ))
    }

    pub fn desktop_enabled(&self) -> bool {
        self.browser_sessions.load(Ordering::Acquire) > 0
    }

    pub fn desktop_input(observation: &Observation) -> Option<String> {
        let ObservationKind::FocusedApplicationChanged { app_id, title, .. } = &observation.kind
        else {
            return None;
        };
        if app_id.trim().is_empty() {
            return None;
        }
        let app: String = app_id.chars().take(160).collect();
        let title: String = title
            .as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .take(320)
            .collect();
        Some(format!(
            "task: classification | query: Application: {app}\nWindow title: {title}"
        ))
    }

    pub async fn embed(&self, input: &str) -> Result<Vec<i16>, ClientError> {
        let _slot = self.slots.try_acquire()?;
        let request = self
            .client
            .post(self.endpoint.clone())
            .json(&serde_json::json!({ "model": MODEL, "input": input }));
        let request = if let Some(key) = &self.key {
            request.bearer_auth(key)
        } else {
            request
        };
        let response = request
            .send()
            .await?
            .error_for_status()?
            .json::<EmbeddingResponse>()
            .await?;
        if response.model != MODEL || response.data.len() != 1 {
            return Err("Unexpected embedding model or response shape".into());
        }
        quantize(&response.data[0].embedding).ok_or_else(|| "Invalid embedding vector".into())
    }

    pub fn attach(observation: &mut Observation, vector: Vec<i16>) {
        match &mut observation.kind {
            ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2, ..
            }
            | ObservationKind::ActiveBrowserTabChanged {
                embedding_gemma_2, ..
            }
            | ObservationKind::ActiveBrowserTabTitleChanged {
                embedding_gemma_2, ..
            } => {
                *embedding_gemma_2 = vector;
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    model: String,
    data: Vec<Embedding>,
}

#[derive(Deserialize)]
struct Embedding {
    embedding: Vec<f32>,
}

fn quantize(vector: &[f32]) -> Option<Vec<i16>> {
    if vector.len() != EMBEDDING_GEMMA_2_DIMENSIONS {
        return None;
    }
    let norm = vector
        .iter()
        .map(|x| f64::from(*x).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    Some(
        vector
            .iter()
            .map(|sample| (f64::from(*sample) / norm * f64::from(i16::MAX)).round() as i16)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizes_unit_vectors_and_rejects_wrong_dimensions_or_empty_weights() {
        let mut vector = vec![0.0; EMBEDDING_GEMMA_2_DIMENSIONS];
        assert!(quantize(&vector).is_none());
        vector[7] = -4.0;
        assert_eq!(quantize(&vector).unwrap()[7], -i16::MAX);
        assert!(quantize(&vector[..10]).is_none());
    }
}
