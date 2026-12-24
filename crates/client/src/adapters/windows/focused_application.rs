use std::{
    cell::RefCell,
    io,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use async_trait::async_trait;
use timetracker_model::{AdapterStatus, Observation, ObservationKind, ObservationType};
use tokio::sync::{mpsc, oneshot, watch};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            CHILDID_SELF, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow,
            GetWindowTextW, GetWindowThreadProcessId, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
        },
    },
};

use super::{desktop_available, pump_messages, send, stopped, unavailable};
use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

#[derive(Default, PartialEq, Eq)]
struct ActiveWindow {
    app_id: String,
    title: Option<String>,
}

fn read_window(window: HWND, collect_titles: bool) -> io::Result<ActiveWindow> {
    if window.is_null() {
        return Ok(ActiveWindow::default());
    }

    // SAFETY: the buffers are initialized and sized for the Win32 calls.
    unsafe {
        let mut pid = 0;
        if GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return Err(io::Error::last_os_error());
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut path = vec![0u16; 32768];
        let mut length = path.len() as u32;
        let result = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
        let error = io::Error::last_os_error();
        CloseHandle(process);
        if result == 0 {
            return Err(error);
        }

        let title = if collect_titles {
            let mut title = vec![0u16; 32768];
            let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
            (length > 0).then(|| String::from_utf16_lossy(&title[..length as usize]))
        } else {
            None
        };
        Ok(ActiveWindow {
            app_id: String::from_utf16_lossy(&path[..length as usize]).to_lowercase(),
            title,
        })
    }
}

struct FocusEvents {
    collect_titles: bool,
    sender: mpsc::UnboundedSender<(time::OffsetDateTime, io::Result<ActiveWindow>)>,
}

thread_local! {
    static FOCUS_EVENTS: RefCell<Option<FocusEvents>> = const { RefCell::new(None) };
}

unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _event_time: u32,
) {
    if object != OBJID_WINDOW || child != CHILDID_SELF as i32 {
        return;
    }
    // SAFETY: GetForegroundWindow takes no arguments and returns a borrowed HWND.
    if event == EVENT_OBJECT_NAMECHANGE
        && (window.is_null() || window != unsafe { GetForegroundWindow() })
    {
        return;
    }
    FOCUS_EVENTS.with(|events| {
        if let Some(events) = events.borrow().as_ref() {
            let now = time::OffsetDateTime::now_utc();
            let _ = events
                .sender
                .send((now, read_window(window, events.collect_titles)));
        }
    });
}

struct FocusHook(HWINEVENTHOOK);

impl FocusHook {
    fn new(event: u32) -> io::Result<Self> {
        // SAFETY: the callback is static and the installing thread pumps messages.
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                null_mut(),
                Some(on_window_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(hook))
    }
}

impl Drop for FocusHook {
    fn drop(&mut self) {
        // SAFETY: destruction runs on the same thread that installed the hook.
        unsafe { UnhookWinEvent(self.0) };
    }
}

struct FocusListener {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl FocusListener {
    async fn start(events: FocusEvents) -> Result<Self, ClientError> {
        desktop_available()?;
        let collect_titles = events.collect_titles;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready, started) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("timetracker-windows-focus".into())
            .spawn(move || {
                let hooks = FocusHook::new(EVENT_SYSTEM_FOREGROUND).and_then(|foreground| {
                    let title = collect_titles
                        .then(|| FocusHook::new(EVENT_OBJECT_NAMECHANGE))
                        .transpose()?;
                    Ok((foreground, title))
                });
                let hooks = match hooks {
                    Ok(hooks) => hooks,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                // Subscribe before taking the initial snapshot so events during startup are queued.
                let now = time::OffsetDateTime::now_utc();
                let _ = events.sender.send((
                    now,
                    read_window(unsafe { GetForegroundWindow() }, collect_titles),
                ));
                FOCUS_EVENTS.with(|slot| *slot.borrow_mut() = Some(events));
                if ready.send(Ok(())).is_ok() {
                    pump_messages(&thread_stop);
                }
                drop(hooks);
                FOCUS_EVENTS.with(|slot| *slot.borrow_mut() = None);
            })?;
        let listener = Self {
            stop,
            worker: Some(worker),
        };
        started.await??;
        Ok(listener)
    }
}

impl Drop for FocusListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub struct FocusedApplicationAdapter {
    collect_titles: bool,
}

impl Default for FocusedApplicationAdapter {
    fn default() -> Self {
        let collect_titles = std::env::var("TIMETRACKER_COLLECT_WINDOW_TITLES")
            .as_deref()
            .map_or(true, window_titles_enabled);
        Self::new(collect_titles)
    }
}

fn window_titles_enabled(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

impl FocusedApplicationAdapter {
    pub fn new(collect_titles: bool) -> Self {
        Self { collect_titles }
    }

    async fn listen(
        &self,
        sender: mpsc::UnboundedSender<(time::OffsetDateTime, io::Result<ActiveWindow>)>,
    ) -> Result<FocusListener, ClientError> {
        FocusListener::start(FocusEvents {
            collect_titles: self.collect_titles,
            sender,
        })
        .await
    }
}

#[async_trait]
impl DesktopAdapter for FocusedApplicationAdapter {
    fn id(&self) -> &'static str {
        "windows.focused-application"
    }

    fn observation_type(&self) -> ObservationType {
        ObservationType::FocusedApplication
    }

    async fn probe(&self) -> AdapterStatus {
        let (sender, _events) = mpsc::unbounded_channel();
        self.listen(sender)
            .await
            .map_or_else(unavailable, |_| AdapterStatus::Available)
    }

    async fn run(
        &mut self,
        output: mpsc::Sender<AdapterOutput>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        if *shutdown.borrow() || shutdown.has_changed().is_err() || output.is_closed() {
            return Ok(());
        }
        let (sender, mut events) = mpsc::unbounded_channel();
        let _listener = self.listen(sender).await?;
        let mut previous = None;
        let mut status = None;
        loop {
            let event = tokio::select! {
                biased;
                _ = stopped(&mut shutdown) => return Ok(()),
                _ = output.closed() => return Ok(()),
                event = events.recv() => event.ok_or("Windows focus listener stopped")?,
            };
            let (occurred_at, window) = event;
            let current_status = match &window {
                Ok(_) => AdapterStatus::Available,
                Err(error) => unavailable(error),
            };
            if status.as_ref() != Some(&current_status) {
                if !send(
                    &output,
                    &mut shutdown,
                    AdapterOutput::Status {
                        adapter_id: self.id(),
                        observation_type: self.observation_type(),
                        status: current_status.clone(),
                    },
                )
                .await
                {
                    return Ok(());
                }
                status = Some(current_status);
            }
            match window {
                Ok(window) if previous.as_ref() != Some(&window) => {
                    let kind = ObservationKind::FocusedApplicationChanged {
                        app_id: window.app_id.clone(),
                        title: window.title.clone(),
                        embedding_gemma_2: vec![],
                    };
                    previous = Some(window);
                    let event = Observation { occurred_at, kind };
                    if !send(&output, &mut shutdown, AdapterOutput::Observation(event)).await {
                        return Ok(());
                    }
                }
                Err(_) => previous = None,
                _ => {}
            }
        }
    }
}
