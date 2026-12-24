//! Windows desktop adapters. Run in the interactive user's session, not a service.
mod focused_application;
mod input;
mod polling;
mod power;

#[cfg(test)]
mod session_test;

use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};

use timetracker_model::{AdapterStatus, Observation, ObservationKind};
use tokio::sync::{mpsc, watch};
use windows_sys::Win32::{
    System::StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop},
    UI::WindowsAndMessaging::{
        DispatchMessageW, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

use super::{
    AdapterOutput, DEFAULT_ACTIVITY_WINDOW_DURATION, DesktopAdapter, MouseKeyboardActivityAdapter,
};
pub use focused_application::FocusedApplicationAdapter;
pub use input::{KeyboardAdapter, MouseClickAdapter, MouseMoveAdapter};
pub use polling::IdleAdapter;

pub fn default_adapters() -> Vec<Box<dyn DesktopAdapter>> {
    vec![
        Box::new(FocusedApplicationAdapter::default()),
        Box::new(IdleAdapter::default()),
        Box::new(MouseKeyboardActivityAdapter::new(
            Box::new(KeyboardAdapter),
            Box::new(MouseClickAdapter),
            Box::new(MouseMoveAdapter),
            DEFAULT_ACTIVITY_WINDOW_DURATION,
        )),
    ]
}

fn unavailable(error: impl std::fmt::Display) -> AdapterStatus {
    AdapterStatus::Unavailable {
        reason: error.to_string(),
    }
}

fn desktop_available() -> io::Result<()> {
    // SAFETY: no borrowed pointers; the returned desktop handle is closed here.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return Err(io::Error::last_os_error());
        }
        CloseDesktop(desktop);
    }
    Ok(())
}

fn pump_messages(stop: &AtomicBool) {
    // Both hook APIs deliver callbacks to the thread that installed the hook.
    // Bound the wait and each batch so shutdown works with or without input.
    unsafe {
        let mut message = std::mem::zeroed();
        while !stop.load(Ordering::Relaxed) {
            MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 25, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            for _ in 0..64 {
                if PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                if message.message == WM_QUIT {
                    return;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

fn observation(kind: ObservationKind) -> AdapterOutput {
    AdapterOutput::Observation(Observation {
        occurred_at: time::OffsetDateTime::now_utc(),
        kind,
    })
}

// Both channel backpressure and receiver closure must allow shutdown to finish.
async fn send(
    output: &mpsc::Sender<AdapterOutput>,
    shutdown: &mut watch::Receiver<bool>,
    event: AdapterOutput,
) -> bool {
    tokio::select! {
        biased;
        _ = stopped(shutdown) => false,
        result = output.send(event) => result.is_ok(),
    }
}

async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow_and_update() || shutdown.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use timetracker_model::ObservationType;

    #[test]
    fn defaults_cover_all_types_with_unique_ids() {
        let adapters = crate::adapters::default_adapters().unwrap();
        assert_eq!(
            adapters
                .iter()
                .map(|a| a.observation_type())
                .collect::<Vec<_>>(),
            vec![
                ObservationType::FocusedApplication,
                ObservationType::Idle,
                ObservationType::MouseKeyboardActivity,
            ]
        );
        let mut ids = adapters.iter().map(|a| a.id()).collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), adapters.len());
    }

    #[tokio::test]
    async fn every_adapter_honors_initial_shutdown_and_closed_output() {
        for mut adapter in default_adapters() {
            let (output, _events) = mpsc::channel(1);
            let (_shutdown, stop) = watch::channel(true);
            tokio::time::timeout(Duration::from_secs(2), adapter.run(output, stop))
                .await
                .unwrap()
                .unwrap();

            let (output, events) = mpsc::channel(1);
            drop(events);
            let (_shutdown, stop) = watch::channel(false);
            tokio::time::timeout(Duration::from_secs(2), adapter.run(output, stop))
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn shutdown_interrupts_backpressure_and_sender_disconnection() {
        for disconnect in [false, true] {
            let (output, _events) = mpsc::channel(1);
            output
                .send(observation(ObservationKind::MouseMoved { x: 0, y: 0 }))
                .await
                .unwrap();
            let (shutdown, mut stop) = watch::channel(false);
            let task = tokio::spawn(async move {
                send(
                    &output,
                    &mut stop,
                    observation(ObservationKind::MouseMoved { x: 0, y: 0 }),
                )
                .await
            });
            tokio::task::yield_now().await;
            if !disconnect {
                shutdown.send(true).unwrap();
            }
            drop(shutdown);
            assert!(
                !tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap()
            );
        }
    }
}
