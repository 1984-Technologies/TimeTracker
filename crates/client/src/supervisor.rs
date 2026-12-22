use std::time::Duration;

use timetracker_model::{AdapterStatus, ObservationType};
use tokio::{
    sync::{mpsc, watch},
    task::{JoinError, JoinHandle},
};

use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

pub struct CollectionSupervisor {
    shutdown: Option<watch::Sender<bool>>,
    tasks: Vec<JoinHandle<(usize, Box<dyn DesktopAdapter>)>>,
}

impl CollectionSupervisor {
    pub async fn start(
        adapters: Vec<Box<dyn DesktopAdapter>>,
        output: mpsc::Sender<AdapterOutput>,
    ) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = Vec::with_capacity(adapters.len());

        for (index, mut adapter) in adapters.into_iter().enumerate() {
            let adapter_id = adapter.id();
            let observation_type = adapter.observation_type();
            let task_output = output.clone();
            let task_shutdown = shutdown_rx.clone();

            tasks.push(tokio::spawn(async move {
                let mut shutdown = task_shutdown;
                let mut recovering_input = false;
                let mut last_status = None;
                while !*shutdown.borrow() && !task_output.is_closed() {
                    let status = adapter.probe().await;
                    let available = status == AdapterStatus::Available;
                    if last_status.as_ref() != Some(&status) {
                        last_status = Some(status.clone());
                        if task_output
                            .send(AdapterOutput::Status {
                                adapter_id,
                                observation_type,
                                status,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    if *shutdown.borrow() {
                        break;
                    }

                    if available {
                        let result =
                            run_with_heartbeat(&mut *adapter, &task_output, shutdown.clone()).await;
                        if *shutdown.borrow() || task_output.is_closed() {
                            break;
                        }

                        let reason = match result {
                            Ok(()) => "Adapter stopped".to_owned(),
                            Err(error) => format!("adapter run failed: {error}"),
                        };
                        let status = AdapterStatus::Unavailable { reason };
                        last_status = Some(status.clone());
                        if task_output
                            .send(AdapterOutput::Status {
                                adapter_id,
                                observation_type,
                                status,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                        recovering_input =
                            observation_type == ObservationType::MouseKeyboardActivity;
                    }

                    if !recovering_input {
                        break;
                    }
                    tokio::select! {
                        _ = shutdown.wait_for(|stopping| *stopping) => break,
                        _ = task_output.closed() => break,
                        _ = tokio::time::sleep(INPUT_RETRY_DELAY) => {}
                    }
                }

                (index, adapter)
            }));
        }

        Self {
            shutdown: Some(shutdown_tx),
            tasks,
        }
    }

    pub async fn stop(self) -> Result<(), ClientError> {
        let Self { shutdown, tasks } = self;

        if let Some(shutdown) = shutdown {
            shutdown.send_replace(true);
        }

        let mut first_join_error: Option<JoinError> = None;
        for (expected_index, task) in tasks.into_iter().enumerate() {
            match task.await {
                Ok((adapter_index, adapter)) => {
                    debug_assert_eq!(adapter_index, expected_index);
                    drop(adapter);
                }
                Err(error) => {
                    if first_join_error.is_none() {
                        first_join_error = Some(error);
                    }
                }
            }
        }

        if let Some(error) = first_join_error {
            return Err(Box::new(error));
        }
        Ok(())
    }
}

const INPUT_RETRY_DELAY: Duration = Duration::from_secs(2);
const SENSOR_INTERVAL: Duration = Duration::from_secs(30);

async fn run_with_heartbeat(
    adapter: &mut dyn DesktopAdapter,
    output: &mpsc::Sender<AdapterOutput>,
    shutdown: watch::Receiver<bool>,
) -> Result<(), ClientError> {
    let kind = adapter.observation_type();
    if kind == ObservationType::BrowserActivity {
        // Browser sessions report successful peer heartbeats themselves.
        return adapter.run(output.clone(), shutdown).await;
    }

    let id = adapter.id();
    let (tx, mut rx) = mpsc::channel(32);
    let run = adapter.run(tx, shutdown);
    tokio::pin!(run);
    let mut healthy = true;
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + SENSOR_INTERVAL,
        SENSOR_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = loop {
        tokio::select! {
            result = &mut run => break result,
            Some(event) = rx.recv() => {
                if let AdapterOutput::Status { adapter_id, status, .. } = &event
                    && *adapter_id == id
                {
                    healthy = *status == AdapterStatus::Available;
                }
                if output.send(event).await.is_err() {
                    return Ok(());
                }
            }
            _ = interval.tick() => {
                if healthy {
                    let _ = output.try_send(AdapterOutput::SensorHeartbeat(kind));
                }
            }
            _ = output.closed() => return Ok(()),
        }
    };

    while let Ok(event) = rx.try_recv() {
        if output.send(event).await.is_err() {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use async_trait::async_trait;
    use timetracker_model::{AdapterStatus, ObservationType};
    use tokio::sync::{mpsc, watch};

    use super::CollectionSupervisor;
    use crate::{
        ClientError,
        adapters::{AdapterOutput, DesktopAdapter},
    };

    struct FakeAdapter {
        id: &'static str,
        kind: ObservationType,
        probe_status: AdapterStatus,
        run_count: Arc<AtomicUsize>,
        fail_on_run: bool,
    }

    #[async_trait]
    impl DesktopAdapter for FakeAdapter {
        fn id(&self) -> &'static str {
            self.id
        }

        fn observation_type(&self) -> ObservationType {
            self.kind
        }

        async fn probe(&self) -> AdapterStatus {
            self.probe_status.clone()
        }

        async fn run(
            &mut self,
            _output: mpsc::Sender<AdapterOutput>,
            mut shutdown: watch::Receiver<bool>,
        ) -> Result<(), ClientError> {
            let previous_runs = self.run_count.fetch_add(1, Ordering::SeqCst);
            if self.fail_on_run && previous_runs == 0 {
                return Err(Box::new(io::Error::other(
                    "synthetic event handler failure",
                )));
            }

            loop {
                if *shutdown.borrow() {
                    return Ok(());
                }
                if shutdown.changed().await.is_err() {
                    return Ok(());
                }
            }
        }
    }

    fn fake_adapter(
        probe_status: AdapterStatus,
        run_count: Arc<AtomicUsize>,
        fail_on_run: bool,
    ) -> Box<dyn DesktopAdapter> {
        Box::new(FakeAdapter {
            id: "test.fake-adapter",
            kind: ObservationType::Idle,
            probe_status,
            run_count,
            fail_on_run,
        })
    }

    async fn wait_for_run_count(run_count: &AtomicUsize, expected: usize) {
        for _ in 0..100 {
            if run_count.load(Ordering::SeqCst) == expected {
                return;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(run_count.load(Ordering::SeqCst), expected);
    }

    #[tokio::test]
    async fn starts_available_adapters_and_stops_them() {
        let run_count = Arc::new(AtomicUsize::new(0));
        let (output_tx, mut output_rx) = mpsc::channel(8);
        let supervisor = CollectionSupervisor::start(
            vec![fake_adapter(
                AdapterStatus::Available,
                run_count.clone(),
                false,
            )],
            output_tx,
        )
        .await;

        let status = output_rx.recv().await.unwrap();
        assert!(matches!(
            status,
            AdapterOutput::Status {
                status: AdapterStatus::Available,
                ..
            }
        ));
        wait_for_run_count(&run_count, 1).await;
        supervisor.stop().await.unwrap();
        assert_eq!(run_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unavailable_adapters_report_status_and_are_not_run() {
        let run_count = Arc::new(AtomicUsize::new(0));
        let (output_tx, mut output_rx) = mpsc::channel(8);
        let supervisor = CollectionSupervisor::start(
            vec![fake_adapter(
                AdapterStatus::Unavailable {
                    reason: "test permission missing".to_owned(),
                },
                run_count.clone(),
                false,
            )],
            output_tx,
        )
        .await;

        let output = output_rx.recv().await.unwrap();
        assert!(matches!(
            output,
            AdapterOutput::Status {
                status: AdapterStatus::Unavailable { .. },
                ..
            }
        ));
        assert_eq!(run_count.load(Ordering::SeqCst), 0);
        supervisor.stop().await.unwrap();
    }

    #[tokio::test]
    async fn run_errors_are_reported_as_status() {
        let run_count = Arc::new(AtomicUsize::new(0));
        let (output_tx, mut output_rx) = mpsc::channel(8);
        let supervisor = CollectionSupervisor::start(
            vec![fake_adapter(
                AdapterStatus::Available,
                run_count.clone(),
                true,
            )],
            output_tx,
        )
        .await;

        let available = output_rx.recv().await.unwrap();
        assert!(matches!(
            available,
            AdapterOutput::Status {
                status: AdapterStatus::Available,
                ..
            }
        ));
        let failed = output_rx.recv().await.unwrap();
        assert!(matches!(
            failed,
            AdapterOutput::Status {
                status: AdapterStatus::Unavailable { .. },
                ..
            }
        ));
        assert_eq!(run_count.load(Ordering::SeqCst), 1);
        supervisor.stop().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn input_collector_restarts_after_a_runtime_error() {
        let run_count = Arc::new(AtomicUsize::new(0));
        let (output, mut events) = mpsc::channel(8);
        let supervisor = CollectionSupervisor::start(
            vec![Box::new(FakeAdapter {
                id: "test.input-activity",
                kind: ObservationType::MouseKeyboardActivity,
                probe_status: AdapterStatus::Available,
                run_count: run_count.clone(),
                fail_on_run: true,
            })],
            output,
        )
        .await;
        for expected_available in [true, false, true] {
            let next = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap();
            let AdapterOutput::Status { status, .. } = next else {
                panic!("expected adapter status")
            };
            assert_eq!(status == AdapterStatus::Available, expected_available);
        }
        wait_for_run_count(&run_count, 2).await;
        supervisor.stop().await.unwrap();
    }
}
