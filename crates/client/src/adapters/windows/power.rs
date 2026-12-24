use std::{
    collections::HashMap,
    ffi::c_void,
    io,
    ptr::null_mut,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use timetracker_model::{Observation, ObservationKind};
use tokio::sync::mpsc;
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
        PowerUnregisterSuspendResumeNotification,
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
};

use crate::adapters::AdapterOutput;

// The context is a subscription ID, not a dereferenced pointer. A callback already
// in flight at shutdown can safely find that its subscription has been removed.
static SUBSCRIBERS: LazyLock<Mutex<HashMap<usize, mpsc::UnboundedSender<AdapterOutput>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

pub(super) struct PowerListener {
    id: usize,
    registration: HPOWERNOTIFY,
}

impl PowerListener {
    pub(super) fn start() -> io::Result<(Self, mpsc::UnboundedReceiver<AdapterOutput>)> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (sender, events) = mpsc::unbounded_channel();
        SUBSCRIBERS.lock().unwrap().insert(id, sender);
        let mut parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(on_power_event),
            Context: id as *mut c_void,
        };
        let mut registration = null_mut();
        // SAFETY: Windows copies the callback and context during registration.
        let result = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&mut parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(),
                &mut registration,
            )
        };
        if result != ERROR_SUCCESS {
            SUBSCRIBERS.lock().unwrap().remove(&id);
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        Ok((
            Self {
                id,
                registration: registration as HPOWERNOTIFY,
            },
            events,
        ))
    }
}

impl Drop for PowerListener {
    fn drop(&mut self) {
        SUBSCRIBERS.lock().unwrap().remove(&self.id);
        // SAFETY: this is the opaque handle returned by the successful registration.
        let result = unsafe { PowerUnregisterSuspendResumeNotification(self.registration) };
        if result != ERROR_SUCCESS {
            tracing::warn!(
                error = result,
                "failed to unregister Windows power notifications"
            );
        }
    }
}

unsafe extern "system" fn on_power_event(
    context: *const c_void,
    event: u32,
    _setting: *const c_void,
) -> u32 {
    let sleeping = match event {
        PBT_APMSUSPEND => true,
        // A user-triggered wake can also send PBT_APMRESUMESUSPEND.
        // PBT_APMRESUMEAUTOMATIC is sent on every wake.
        PBT_APMRESUMEAUTOMATIC => false,
        _ => return ERROR_SUCCESS,
    };
    let occurred_at = time::OffsetDateTime::now_utc();
    if let Ok(subscribers) = SUBSCRIBERS.lock()
        && let Some(sender) = subscribers.get(&(context as usize))
    {
        let _ = sender.send(AdapterOutput::Observation(Observation {
            occurred_at,
            kind: ObservationKind::SystemSleepChanged { sleeping },
        }));
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::PBT_APMRESUMESUSPEND;

    #[test]
    fn native_registration_delivers_suspend_and_one_resume() {
        let (listener, mut events) = PowerListener::start().unwrap();
        let context = listener.id as *const c_void;
        // SAFETY: these are the parameters supplied by the registered callback.
        unsafe {
            on_power_event(context, PBT_APMSUSPEND, null_mut());
            on_power_event(context, PBT_APMRESUMEAUTOMATIC, null_mut());
            on_power_event(context, PBT_APMRESUMESUSPEND, null_mut());
        }
        for state in [true, false] {
            assert!(matches!(
                events.try_recv().unwrap(),
                AdapterOutput::Observation(Observation {
                    kind: ObservationKind::SystemSleepChanged { sleeping },
                    ..
                }) if sleeping == state
            ));
        }
        assert!(events.try_recv().is_err());
        drop(listener);
        // SAFETY: callback IDs can safely be looked up after deregistration.
        unsafe { on_power_event(context, PBT_APMSUSPEND, null_mut()) };
        assert!(matches!(
            events.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }
}
