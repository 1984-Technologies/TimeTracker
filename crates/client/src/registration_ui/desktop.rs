use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use arboard::Clipboard;
use qrcode::{QrCode, render::svg};
use serde::Serialize;
use tauri::{
    Manager, RunEvent, State, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tokio::sync::watch;

use super::{
    RegistrationUiState,
    collection::{run_collection, wait_for_shutdown_signal},
    flow::{Status, await_registration},
};
use crate::{
    ClientError,
    adapters::{
        DesktopAdapter,
        browser::{BrowserAdapterManager, manager::DEFAULT_BROWSER_ADDR, token::PairingTokenStore},
    },
    registration::{ClientAuthService, DeviceCredentialStore, HttpAuthClient},
};

#[cfg(target_os = "macos")]
thread_local! {
    static MAC_RUNTIME: std::cell::RefCell<Option<crate::adapters::MacOsAdapterRuntime>> = const { std::cell::RefCell::new(None) };
}

struct DesktopState {
    url: String,
    qr_svg: String,
    device_id: String,
    status: watch::Sender<Status>,
    retry: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    finished: AtomicBool,
    tray_available: AtomicBool,
    pairing: Arc<PairingTokenStore>,
    browser_manager: BrowserAdapterManager,
    // Retain clipboard ownership on Linux until another application reads it.
    clipboard: Mutex<Option<Clipboard>>,
}

#[derive(Serialize)]
struct Snapshot {
    #[serde(flatten)]
    status: Status,
    enrollment_url: String,
    qr_svg: String,
    device_id: String,
    browser_endpoint: String,
    connected_browsers: Vec<&'static str>,
    tray_available: bool,
}

#[tauri::command]
fn registration_snapshot(state: State<'_, DesktopState>) -> Snapshot {
    Snapshot {
        status: state.status.borrow().clone(),
        enrollment_url: state.url.clone(),
        qr_svg: state.qr_svg.clone(),
        device_id: state.device_id.clone(),
        browser_endpoint: format!("ws://{}/browser-events", state.browser_manager.bind_addr),
        connected_browsers: state.browser_manager.connected_browsers(),
        tray_available: state.tray_available.load(Ordering::SeqCst),
    }
}

#[tauri::command]
fn retry_registration(state: State<'_, DesktopState>) {
    if !state.finished.load(Ordering::SeqCst) {
        state
            .retry
            .send_modify(|version| *version = version.wrapping_add(1));
    }
}

#[tauri::command]
fn open_enrollment_link(state: State<'_, DesktopState>) -> Result<(), &'static str> {
    open::that_detached(&state.url)
        .map_err(|_| "Could not open the browser. Copy the link instead.")
}

#[tauri::command]
fn copy_enrollment_link(state: State<'_, DesktopState>) -> Result<(), &'static str> {
    copy_text(&state, &state.url)
}

fn copy_text(state: &DesktopState, text: &str) -> Result<(), &'static str> {
    let mut clipboard = state
        .clipboard
        .lock()
        .map_err(|_| "Clipboard unavailable. Show and copy the text instead.")?;
    if clipboard.is_none() {
        *clipboard = Some(
            Clipboard::new()
                .map_err(|_| "Clipboard unavailable. Show and copy the text instead.")?,
        );
    }
    clipboard
        .as_mut()
        .unwrap()
        .set_text(text.to_owned())
        .map_err(|_| "Could not copy. Show and copy the text instead.")
}

#[tauri::command]
fn show_browser_pairing_token(state: State<'_, DesktopState>) -> String {
    state.pairing.current()
}

#[tauri::command]
fn copy_browser_pairing_token(state: State<'_, DesktopState>) -> Result<(), &'static str> {
    copy_text(&state, &state.pairing.current())
}

#[tauri::command]
fn regenerate_browser_pairing_token(state: State<'_, DesktopState>) -> Result<(), &'static str> {
    state
        .pairing
        .regenerate()
        .map(|_| ())
        .map_err(|_| "Could not save the new pairing token")
}

#[tauri::command]
fn close_client(window: tauri::Window) -> Result<(), &'static str> {
    window.close().map_err(|_| "Could not close the window.")
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main")
        && let Err(error) = window
            .show()
            .and_then(|_| window.unminimize())
            .and_then(|_| window.set_focus())
    {
        eprintln!("Could not reopen TimeTracker: {error}");
    }
}

fn install_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open-client", "Open TimeTracker", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit-client", "Quit TimeTracker", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| tauri::Error::Io(std::io::Error::other("Missing TimeTracker tray icon")))?;
    TrayIconBuilder::with_id("timetracker")
        .icon(icon)
        .tooltip("TimeTracker")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open-client" => show_main_window(app),
            // ExitRequested keeps the runtime alive until collection has drained.
            "quit-client" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

async fn create_adapters(
    app: &tauri::AppHandle,
) -> Result<Vec<Box<dyn DesktopAdapter>>, ClientError> {
    let mut adapters = {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            app.run_on_main_thread(move || {
                let result = crate::adapters::default_adapters().map(|(runtime, adapters)| {
                    // Tauri drives NSApplication on the main thread. Running the monitor's
                    // second event loop would replace Tauri's delegate and break shutdown.
                    MAC_RUNTIME.with(|slot| *slot.borrow_mut() = Some(runtime));
                    adapters
                });
                let _ = tx.send(result);
            })?;
            rx.await?
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = app;
            crate::adapters::default_adapters()
        }
    }?;
    let state = app.state::<DesktopState>();
    adapters.push(Box::new(state.browser_manager.clone()));
    Ok(adapters)
}

async fn registration_and_collection(
    app: &tauri::AppHandle,
    auth: Arc<ClientAuthService>,
    mut retry: watch::Receiver<u64>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), ClientError> {
    let state = app.state::<DesktopState>();
    let approved = await_registration(
        || async {
            if !auth.check_registration().await?.registered {
                return Ok(false);
            }
            auth.access_token().await?;
            Ok(true)
        },
        &state.status,
        &mut retry,
        &mut shutdown,
    )
    .await;
    if !approved || *shutdown.borrow() {
        return Ok(());
    }
    let adapters = create_adapters(app).await?;
    if *shutdown.borrow() {
        return Ok(());
    }
    state.status.send_replace(Status::Registered);
    run_collection(
        adapters,
        auth,
        state.browser_manager.embeddings(),
        async move {
            let _ = shutdown.wait_for(|stopping| *stopping).await;
            Ok(())
        },
        || {
            state.status.send_replace(Status::Stopping);
        },
    )
    .await
}

async fn approve_local_device(auth: &ClientAuthService) -> Result<(), ClientError> {
    use serde_json::json;
    use timetracker_model::auth::{AdminLoginRequest, TokenResponse};

    if auth.check_registration().await?.registered {
        return Ok(());
    }
    let http = reqwest::Client::new();
    let base = &auth.http.base_url;
    let token = http
        .post(format!("{base}/api/auth/login"))
        .json(&AdminLoginRequest {
            username: std::env::var("INITIAL_ADMIN_USERNAME")?,
            password: std::env::var("INITIAL_ADMIN_PASSWORD")?,
        })
        .send()
        .await?
        .error_for_status()?
        .json::<TokenResponse>()
        .await?;
    let users = http
        .get(format!("{base}/users"))
        .bearer_auth(&token.access_token)
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<serde_json::Value>>()
        .await?;
    let user = if let Some(user) = users.into_iter().find(|user| user["name"] == "Local user") {
        user
    } else {
        http.post(format!("{base}/users"))
            .bearer_auth(&token.access_token)
            .json(&json!({"name": "Local user"}))
            .send()
            .await?
            .error_for_status()?
            .json::<serde_json::Value>()
            .await?
    };
    http.post(format!("{base}/api/devices"))
        .bearer_auth(&token.access_token)
        .json(&json!({
            "device_id": auth.device_id(),
            "credential_hash": auth.credential_hash()?,
            "user_id": user["id"],
        }))
        .send()
        .await?
        .error_for_status()?;
    println!("Approved this device for Local user. Collection will start automatically.");
    Ok(())
}

pub fn run() -> Result<(), ClientError> {
    let runtime = tokio::runtime::Runtime::new()?;
    tauri::async_runtime::set(runtime.handle().clone());
    let auth = Arc::new(ClientAuthService::new(
        HttpAuthClient::new(
            std::env::var("TIMETRACKER_HTTP_URL")
                .unwrap_or_else(|_| "http://localhost:8239".into()),
        ),
        DeviceCredentialStore.load_or_create()?,
    ));
    if std::env::var("TIMETRACKER_AUTO_APPROVE").as_deref() == Ok("1") {
        runtime.block_on(approve_local_device(&auth))?;
    }
    let registration = RegistrationUiState {
        auth,
        frontend_url: std::env::var("TIMETRACKER_FRONTEND_URL")
            .unwrap_or_else(|_| "http://localhost:5173".into()),
    };
    let url = registration.enrollment_url()?;
    let qr_svg = QrCode::new(url.as_bytes())?
        .render::<svg::Color>()
        .min_dimensions(256, 256)
        .build();
    let (status, _) = watch::channel(Status::Checking);
    let (retry, retry_rx) = watch::channel(0);
    let (shutdown, shutdown_rx) = watch::channel(false);
    let browser_addr: std::net::SocketAddr = std::env::var("TIMETRACKER_BROWSER_ADDR")
        .unwrap_or_else(|_| DEFAULT_BROWSER_ADDR.into())
        .parse()?;
    if !browser_addr.ip().is_loopback() {
        return Err("TIMETRACKER_BROWSER_ADDR must use loopback".into());
    }
    let browser_origins = std::env::var("TIMETRACKER_BROWSER_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(str::to_owned)
        .collect();
    let pairing = Arc::new(PairingTokenStore::load()?);
    let browser_manager = BrowserAdapterManager::new(browser_addr, browser_origins)
        .with_pairing(Arc::clone(&pairing))
        .with_embeddings();
    let state = DesktopState {
        url,
        qr_svg,
        device_id: registration.auth.device_id().0.to_string(),
        status,
        retry,
        shutdown,
        finished: AtomicBool::new(false),
        tray_available: AtomicBool::new(false),
        pairing,
        browser_manager,
        clipboard: Mutex::new(None),
    };
    let app = tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            registration_snapshot,
            retry_registration,
            open_enrollment_link,
            copy_enrollment_link,
            show_browser_pairing_token,
            copy_browser_pairing_token,
            regenerate_browser_pairing_token,
            close_client
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window
                    .state::<DesktopState>()
                    .tray_available
                    .load(Ordering::SeqCst)
                {
                    if let Err(error) = window.hide() {
                        eprintln!("Could not hide TimeTracker to the tray: {error}");
                    }
                } else {
                    window.app_handle().exit(0);
                }
            }
        })
        .setup(move |app| {
            match install_tray(app) {
                Ok(()) => {
                    app.state::<DesktopState>()
                        .tray_available
                        .store(true, Ordering::SeqCst);
                }
                Err(error) => {
                    eprintln!("System tray unavailable; use the client window to quit: {error}")
                }
            }
            let handle = app.handle().clone();
            let flow_handle = handle.clone();
            let signal_handle = handle.clone();
            let signal_task = tauri::async_runtime::spawn(async move {
                let _ = wait_for_shutdown_signal().await;
                signal_handle
                    .state::<DesktopState>()
                    .shutdown
                    .send_replace(true);
            });
            let flow = tauri::async_runtime::spawn(async move {
                registration_and_collection(&flow_handle, registration.auth, retry_rx, shutdown_rx)
                    .await
            });
            tauri::async_runtime::spawn(async move {
                let failed = !matches!(flow.await, Ok(Ok(())));
                signal_task.abort();
                let state = handle.state::<DesktopState>();
                state.status.send_replace(Status::Stopped { failed });
                state.finished.store(true, Ordering::SeqCst);
                if *state.shutdown.borrow() {
                    handle.exit(i32::from(failed));
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())?;
    let exit_code = app.run_return(|app, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            let state = app.state::<DesktopState>();
            if !state.finished.load(Ordering::SeqCst) {
                api.prevent_exit();
                state.status.send_replace(Status::Stopping);
                state.shutdown.send_replace(true);
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main_window(app),
        _ => {}
    });
    #[cfg(target_os = "macos")]
    MAC_RUNTIME.with(|slot| *slot.borrow_mut() = None);
    if exit_code != 0 {
        return Err(std::io::Error::other("Client stopped with an error").into());
    }
    Ok(())
}
