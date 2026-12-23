use rdev::{listen, Event, EventType};
use serde::Serialize;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

// The low-level listener receives OS keyboard events. Only forward ordinary
// key events to the HUD while the Roblox Player window is foreground.
#[cfg(target_os = "windows")]
fn is_roblox_foreground() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            image_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }

        let mut process_id = 0u32;
        if GetWindowThreadProcessId(hwnd, &mut process_id) == 0 || process_id == 0 {
            return false;
        }

        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id);
        if process.is_null() {
            return false;
        }

        let mut image_name = [0u16; 1024];
        let mut size = image_name.len() as u32;
        let succeeded = QueryFullProcessImageNameW(
            process,
            0,
            image_name.as_mut_ptr(),
            &mut size,
        );
        let _ = CloseHandle(process);

        if succeeded == 0 || size == 0 || size as usize > image_name.len() {
            return false;
        }

        let path = String::from_utf16_lossy(&image_name[..size as usize]);
        let filename = path.rsplit(|character| character == '\\\\' || character == '/').next().unwrap_or("");
        filename.eq_ignore_ascii_case("RobloxPlayerBeta.exe")
    }
}

#[cfg(not(target_os = "windows"))]
fn is_roblox_foreground() -> bool {
    false
}

struct SharedState {
    click_through: Arc<AtomicBool>,
    always_on_top: Arc<AtomicBool>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyboardEvent {
    key: String,
    down: bool,
    held: Vec<String>,
    combo: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowModeEvent {
    click_through: bool,
    always_on_top: bool,
}

#[tauri::command]
fn set_click_through(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    enabled: bool,
) -> Result<(), String> {
    window
        .set_ignore_cursor_events(enabled)
        .map_err(|error| error.to_string())?;
    state.click_through.store(enabled, Ordering::SeqCst);
    let _ = window.app_handle().emit(
        "window-mode",
        WindowModeEvent {
            click_through: enabled,
            always_on_top: state.always_on_top.load(Ordering::SeqCst),
        },
    );
    Ok(())
}

#[tauri::command]
fn set_always_on_top(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    enabled: bool,
) -> Result<(), String> {
    window
        .set_always_on_top(enabled)
        .map_err(|error| error.to_string())?;
    state.always_on_top.store(enabled, Ordering::SeqCst);
    let _ = window.app_handle().emit(
        "window-mode",
        WindowModeEvent {
            click_through: state.click_through.load(Ordering::SeqCst),
            always_on_top: enabled,
        },
    );
    Ok(())
}

#[tauri::command]
fn hide_overlay(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|error| error.to_string())
}

fn normalize_key(key: rdev::Key) -> String {
    let raw = format!("{key:?}");

    if let Some(letter) = raw.strip_prefix("Key") {
        if letter.len() == 1 {
            return letter.to_uppercase();
        }
    }
    if let Some(number) = raw.strip_prefix("Num") {
        if number.len() == 1 {
            return number.to_string();
        }
    }
    if let Some(number) = raw.strip_prefix("Kp") {
        if number.len() == 1 && number.chars().all(|ch| ch.is_ascii_digit()) {
            return format!("NUM{number}");
        }
    }

    match raw.as_str() {
        "ControlLeft" | "ControlRight" => "CTRL".into(),
        "ShiftLeft" | "ShiftRight" => "SHIFT".into(),
        "Alt" | "AltGr" => "ALT".into(),
        "MetaLeft" | "MetaRight" => "WIN".into(),
        "Return" | "KpReturn" => "ENTER".into(),
        "Space" => "SPACE".into(),
        "Tab" => "TAB".into(),
        "Escape" => "ESC".into(),
        "Backspace" => "BACKSPACE".into(),
        "Delete" => "DELETE".into(),
        "UpArrow" => "UP".into(),
        "DownArrow" => "DOWN".into(),
        "LeftArrow" => "LEFT".into(),
        "RightArrow" => "RIGHT".into(),
        "CapsLock" => "CAPSLOCK".into(),
        "BackQuote" => "`".into(),
        "Minus" => "-".into(),
        "Equal" => "=".into(),
        "LeftBracket" => "[".into(),
        "RightBracket" => "]".into(),
        "BackSlash" => "\\\\".into(),
        "SemiColon" => ";".into(),
        "Quote" => "'".into(),
        "Comma" => ",".into(),
        "Dot" => ".".into(),
        "Slash" => "/".into(),
        "KpPlus" => "NUM+".into(),
        "KpMinus" => "NUM-".into(),
        "KpMultiply" => "NUM*".into(),
        "KpDivide" => "NUM/".into(),
        "KpDelete" => "NUM.".into(),
        _ if raw.starts_with("Unknown") => "UNKNOWN".into(),
        _ => raw.to_uppercase(),
    }
}

fn is_modifier(key: &str) -> bool {
    matches!(key, "CTRL" | "ALT" | "SHIFT" | "WIN")
}

fn combo_from_held(held: &HashSet<String>) -> String {
    let mut parts = Vec::new();
    for modifier in ["CTRL", "ALT", "SHIFT", "WIN"] {
        if held.contains(modifier) {
            parts.push(modifier.to_string());
        }
    }
    let mut other: Vec<String> = held
        .iter()
        .filter(|key| !is_modifier(key))
        .cloned()
        .collect();
    other.sort();
    parts.extend(other);
    parts.join("+")
}

fn handle_global_input(
    event: Event,
    app: &AppHandle,
    held_keys: &Mutex<HashSet<String>>,
    click_through: &AtomicBool,
    always_on_top: &AtomicBool,
    f7_latched: &AtomicBool,
    f8_latched: &AtomicBool,
) {
    let (key, down) = match event.event_type {
        EventType::KeyPress(key) => (normalize_key(key), true),
        EventType::KeyRelease(key) => (normalize_key(key), false),
        _ => return,
    };

    // F7/F8 remain global utility shortcuts. All other input is ignored unless
    // Roblox Player is the foreground app; stale held-key state is cleared.
    if !is_roblox_foreground() {
        if let Ok(mut held) = held_keys.lock() {
            held.clear();
        }
        if key != "F7" && key != "F8" {
            return;
        }
    }

    let (held, combo, changed) = {
        let mut held = match held_keys.lock() {
            Ok(held) => held,
            Err(_) => return,
        };
        let changed = if down {
            held.insert(key.clone())
        } else {
            held.remove(&key)
        };
        let list = held.iter().cloned().collect::<Vec<_>>();
        let combo = combo_from_held(&held);
        (list, combo, changed)
    };

    if !changed {
        return;
    }

    if key == "F7" && down && !f7_latched.swap(true, Ordering::SeqCst) {
        let enabled = !click_through.load(Ordering::SeqCst);
        click_through.store(enabled, Ordering::SeqCst);
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.set_ignore_cursor_events(enabled);
        }
        let _ = app.emit(
            "window-mode",
            WindowModeEvent {
                click_through: enabled,
                always_on_top: always_on_top.load(Ordering::SeqCst),
            },
        );
    } else if key == "F7" && !down {
        f7_latched.store(false, Ordering::SeqCst);
    }

    if key == "F8" && down && !f8_latched.swap(true, Ordering::SeqCst) {
        if let Some(window) = app.get_webview_window("main") {
            let visible = window.is_visible().unwrap_or(true);
            if visible {
                let _ = window.hide();
            } else {
                let _ = window.show();
            }
        }
    } else if key == "F8" && !down {
        f8_latched.store(false, Ordering::SeqCst);
    }

    let _ = app.emit(
        "keyboard-event",
        KeyboardEvent {
            key,
            down,
            held,
            combo,
        },
    );
}

pub fn run() {
    let click_through = Arc::new(AtomicBool::new(false));
    let always_on_top = Arc::new(AtomicBool::new(true));
    let state = SharedState {
        click_through: Arc::clone(&click_through),
        always_on_top: Arc::clone(&always_on_top),
    };

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            set_click_through,
            set_always_on_top,
            hide_overlay
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let click_state = Arc::clone(&click_through);
            let top_state = Arc::clone(&always_on_top);

            std::thread::Builder::new()
                .name("fut-keyboard-listener".into())
                .spawn(move || {
                    let held_keys = Mutex::new(HashSet::<String>::new());
                    let f7_latched = AtomicBool::new(false);
                    let f8_latched = AtomicBool::new(false);
                    let hook_app = app_handle.clone();
                    let hook_click_state = Arc::clone(&click_state);
                    let hook_top_state = Arc::clone(&top_state);

                    if let Err(error) = listen(move |event| {
                        handle_global_input(
                            event,
                            &hook_app,
                            &held_keys,
                            &hook_click_state,
                            &hook_top_state,
                            &f7_latched,
                            &f8_latched,
                        );
                    }) {
                        let _ = app_handle.emit("listener-error", format!("{:?}", error));
                    }
                })?;

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running FUT Key HUD");
}
