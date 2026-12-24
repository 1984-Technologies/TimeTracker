use std::{io, time::Duration};

use async_trait::async_trait;
use timetracker_model::{AdapterStatus, ObservationKind, ObservationType};
use tokio::sync::{mpsc, watch};
use windows_sys::Win32::{
    System::SystemInformation::GetTickCount,
    UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
};

use super::{desktop_available, observation, power::PowerListener, send, stopped, unavailable};
use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

fn idle_duration() -> io::Result<Duration> {
    desktop_available()?;
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: info points to an initialized LASTINPUTINFO with the required size.
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(elapsed(GetTickCount(), info.dwTime))
    }
}

fn elapsed(now: u32, last: u32) -> Duration {
    // LASTINPUTINFO is also a 32-bit tick count: handle the 49.7-day wrap.
    Duration::from_millis(now.wrapping_sub(last) as u64)
}

pub struct IdleAdapter {
    idle_threshold: Duration,
}

impl Default for IdleAdapter {
    fn default() -> Self {
        Self::new(Duration::from_secs(60))
    }
}

impl IdleAdapter {
    pub fn new(idle_threshold: Duration) -> Self {
        Self { idle_threshold }
    }
}

async fn poll<T: PartialEq + Clone>(
    adapter_id: &'static str,
    observation_type: ObservationType,
    output: mpsc::Sender<AdapterOutput>,
    mut shutdown: watch::Receiver<bool>,
    mut power_events: Option<mpsc::UnboundedReceiver<AdapterOutput>>,
    mut sample: impl FnMut() -> io::Result<T>,
    kind: impl Fn(T) -> ObservationKind,
) -> Result<(), ClientError> {
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = None;
    let mut status = None;
    loop {
        tokio::select! {
            biased;
            _ = stopped(&mut shutdown) => return Ok(()),
            _ = output.closed() => return Ok(()),
            event = async {
                match power_events.as_mut() {
                    Some(events) => events.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let event = event.ok_or("Windows power listener stopped")?;
                if !send(&output, &mut shutdown, event).await {
                    return Ok(());
                }
                continue;
            }
            _ = ticker.tick() => {}
        }
        let value = sample();
        let current_status = match &value {
            Ok(_) => AdapterStatus::Available,
            Err(error) => unavailable(error),
        };
        if status.as_ref() != Some(&current_status) {
            let event = AdapterOutput::Status {
                adapter_id,
                observation_type,
                status: current_status.clone(),
            };
            if !send(&output, &mut shutdown, event).await {
                return Ok(());
            }
            status = Some(current_status);
        }
        match value {
            Ok(value) if previous.as_ref() != Some(&value) => {
                previous = Some(value.clone());
                if !send(&output, &mut shutdown, observation(kind(value))).await {
                    return Ok(());
                }
            }
            Err(_) => previous = None,
            _ => {}
        }
    }
}

#[async_trait]
impl DesktopAdapter for IdleAdapter {
    fn id(&self) -> &'static str {
        "windows.idle"
    }
    fn observation_type(&self) -> ObservationType {
        ObservationType::Idle
    }
    async fn probe(&self) -> AdapterStatus {
        idle_duration()
            .and_then(|_| PowerListener::start())
            .map_or_else(unavailable, |_| AdapterStatus::Available)
    }
    async fn run(
        &mut self,
        output: mpsc::Sender<AdapterOutput>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        if *shutdown.borrow() || shutdown.has_changed().is_err() || output.is_closed() {
            return Ok(());
        }
        let (_power_listener, power_events) = PowerListener::start()?;
        let threshold = self.idle_threshold;
        poll(
            self.id(),
            self.observation_type(),
            output,
            shutdown,
            Some(power_events),
            || idle_duration().map(|duration| duration >= threshold),
            |idle| ObservationKind::IdleChanged { idle },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_ticks_handle_wraparound() {
        assert_eq!(elapsed(15, u32::MAX - 4), Duration::from_millis(20));
        assert_eq!(elapsed(42, 42), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn polling_deduplicates_changes_and_recovers_after_failure() {
        let (output, mut events) = mpsc::channel(32);
        let (shutdown, stop) = watch::channel(false);
        let mut samples = [
            Ok(false),
            Ok(false),
            Ok(true),
            Err(io::Error::other("unavailable")),
            Err(io::Error::other("unavailable")),
            Ok(true),
            Ok(false),
        ]
        .into_iter();
        let task = tokio::spawn(poll(
            "test",
            ObservationType::Idle,
            output,
            stop,
            None,
            move || samples.next().unwrap_or(Ok(false)),
            |idle| ObservationKind::IdleChanged { idle },
        ));
        let mut states = Vec::new();
        let mut statuses = Vec::new();
        tokio::time::timeout(Duration::from_secs(8), async {
            while states.len() < 4 {
                match events.recv().await.unwrap() {
                    AdapterOutput::Observation(event) => {
                        if let ObservationKind::IdleChanged { idle } = event.kind {
                            states.push(idle);
                        }
                    }
                    AdapterOutput::Status { status, .. } => statuses.push(status),
                    AdapterOutput::SensorHeartbeat(_) => {}
                }
            }
        })
        .await
        .unwrap();
        shutdown.send(true).unwrap();
        task.await.unwrap().unwrap();
        assert_eq!(states, [false, true, true, false]);
        assert_eq!(
            statuses,
            [
                AdapterStatus::Available,
                unavailable("unavailable"),
                AdapterStatus::Available
            ]
        );
    }
}
