use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::time::Instant;

use time::OffsetDateTime;
use timetracker_model::{DeviceId, Event, EventId, EventKind, Observation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{ClientError, adapters::AdapterOutput, queue::EventQueue, upload::GrpcUploadClient};

use crate::{embedding::TabEmbedder, embedding_runtime::ManagedEmbeddings};

pub struct ClientEventService {
    pub(crate) device_id: DeviceId,
    pub(crate) queue: Arc<EventQueue>,
    pub(crate) upload_client: GrpcUploadClient,
    embeddings: Option<Arc<ManagedEmbeddings>>,
}

impl ClientEventService {
    // max number of events processed in 1 iteration of the upload loop
    const LIMIT: usize = 100;
    const RETRY_DELAY: Duration = Duration::from_secs(1);

    pub fn new(
        device_id: DeviceId,
        queue: Arc<EventQueue>,
        upload_client: GrpcUploadClient,
    ) -> Self {
        Self {
            device_id,
            queue,
            upload_client,
            embeddings: None,
        }
    }

    #[cfg(feature = "desktop-ui")]
    pub(crate) fn with_embeddings(mut self, embeddings: Option<Arc<ManagedEmbeddings>>) -> Self {
        self.embeddings = embeddings;
        self
    }

    pub async fn record_outputs(
        &self,
        mut outputs: mpsc::Receiver<AdapterOutput>,
    ) -> Result<(), ClientError> {
        let mut last_heartbeat = HashMap::<_, Instant>::new();
        let mut inferences = tokio::task::JoinSet::new();
        loop {
            let output = tokio::select! {
                Some(result) = inferences.join_next(), if !inferences.is_empty() => {
                    self.enqueue_observation(result?).await?;
                    continue;
                }
                output = outputs.recv() => output,
            };
            let Some(output) = output else { break };
            match output {
                AdapterOutput::Observation(observation) => {
                    if inferences.len() < 4
                        && let Some(input) = TabEmbedder::desktop_input(&observation)
                        && let Some(model) = self
                            .embeddings
                            .as_ref()
                            .and_then(|runtime| runtime.active_for_desktop())
                    {
                        inferences.spawn(async move {
                            let mut observation = observation;
                            if let Ok(vector) = model.embed(&input).await
                                && model.desktop_enabled()
                            {
                                TabEmbedder::attach(&mut observation, vector);
                            }
                            observation
                        });
                    } else {
                        self.enqueue_observation(observation).await?;
                    }
                }
                AdapterOutput::SensorHeartbeat(observation_type) => {
                    let now = Instant::now();
                    if last_heartbeat
                        .get(&observation_type)
                        .is_none_or(|previous| {
                            now.duration_since(*previous) >= Duration::from_secs(15)
                        })
                    {
                        self.enqueue_kind(EventKind::SensorHeartbeat { observation_type })
                            .await?;
                        last_heartbeat.insert(observation_type, now);
                    }
                }
                AdapterOutput::Status {
                    adapter_id,
                    observation_type,
                    status,
                } => {
                    let event_id = EventId(Uuid::new_v4());
                    let timestamp = OffsetDateTime::now_utc();
                    self.queue
                        .push(Event {
                            id: event_id,
                            device_id: self.device_id,
                            occurred_at: timestamp,
                            kind: EventKind::AdapterStatus {
                                adapter_id: adapter_id.to_string(),
                                observation_type,
                                status,
                            },
                        })
                        .await?;
                }
            };
        }
        while let Some(result) = inferences.join_next().await {
            self.enqueue_observation(result?).await?;
        }
        Ok(())
    }

    async fn enqueue_observation(&self, observation: Observation) -> Result<(), ClientError> {
        self.queue
            .push(Event {
                id: EventId(Uuid::new_v4()),
                device_id: self.device_id,
                occurred_at: observation.occurred_at,
                kind: EventKind::Observation(observation.kind),
            })
            .await
    }

    pub async fn enqueue_kind(&self, kind: EventKind) -> Result<(), ClientError> {
        self.queue
            .push(Event {
                id: EventId(Uuid::new_v4()),
                device_id: self.device_id,
                occurred_at: OffsetDateTime::now_utc(),
                kind,
            })
            .await
    }

    pub async fn upload_loop(&self, shutdown: watch::Receiver<bool>) -> Result<(), ClientError> {
        self.upload_loop_with_auth(shutdown, None).await
    }

    pub async fn upload_loop_authenticated(
        &self,
        shutdown: watch::Receiver<bool>,
        auth: &crate::registration::ClientAuthService,
    ) -> Result<(), ClientError> {
        self.upload_loop_with_auth(shutdown, Some(auth)).await
    }

    async fn upload_loop_with_auth(
        &self,
        mut shutdown: watch::Receiver<bool>,
        auth: Option<&crate::registration::ClientAuthService>,
    ) -> Result<(), ClientError> {
        let mut shutting_down = false;

        loop {
            if !shutting_down {
                if *shutdown.borrow() {
                    shutting_down = true;
                } else {
                    tokio::select! {
                        biased;
                        changed = shutdown.changed() => {
                            shutting_down = match changed {
                                Ok(()) => *shutdown.borrow(),
                                Err(_) => true,
                            };
                        }
                        result = self.queue.wait_for_events() => result?,
                    }
                }
            }

            let events = self.queue.pending(Self::LIMIT).await?;
            if events.is_empty() {
                if shutting_down {
                    break;
                }
                continue;
            }

            // Once a request starts, let its timeout determine when it ends. Dropping the
            // request on shutdown can lose this in-memory batch before the server accepts it.
            let result = match auth {
                Some(auth) => self.upload_client.send_authenticated(auth, &events).await,
                None => self.upload_client.send(self.device_id, &events).await,
            };
            match result {
                Ok(event_ids) => self.queue.acknowledge(&event_ids).await?,
                Err(error) => {
                    eprintln!("Failed to upload events: {error}");
                    // Keep unacknowledged events for a later attempt, but do not retry
                    // forever when the client is already stopping.
                    if shutting_down || *shutdown.borrow() || shutdown.has_changed().is_err() {
                        return Err(error);
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Self::RETRY_DELAY) => {}
                        _ = shutdown.wait_for(|stopping| *stopping) => return Err(error),
                    }
                }
            }
        }
        Ok(())
    }
}
