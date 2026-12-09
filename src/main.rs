#![windows_subsystem = "windows"]

use settings::data_root;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cmp::Ordering, fs, io, path::Path, thread};
use sysinfo::{ProcessesToUpdate, System};

mod autostart;
mod bypass;
mod journal;
mod notifications;
mod settings;
mod startup;
mod tray;
mod versions;

slint::include_modules!();

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    active_version: Option<String>,
    selected_strategy: Option<String>,
}

const USER_LIST_FILES: [&str; 3] = [
    "list-general-user.txt",
    "list-exclude-user.txt",
    "ipset-exclude-user.txt",
];

const BASE_STRATEGY: &str = "general.bat";

struct Snapshot {
    running: bool,
    external_running: bypass::External,
    version: String,
    strategies: Vec<String>,
    selected: i32,
    message: String,
    lists: Vec<io::Result<String>>,
    installed: io::Result<Vec<String>>,
}

fn read_inventory(root: &Path) -> io::Result<(String, Vec<String>, i32)> {
    let config: Config = match fs::read(settings::path()?) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((String::new(), Vec::new(), -1))
        }
        Err(error) => return Err(error),
    };
    let Some(version) = config.active_version else {
        return Ok((String::new(), Vec::new(), -1));
    };
    if !matches!(
        std::path::Path::new(&version)
            .components()
            .collect::<Vec<_>>()
            .as_slice(),
        [std::path::Component::Normal(_)]
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid version path",
        ));
    }

    let strategies = read_strategies(&root.join("zapret").join(&version))?;
    let selected = strategies
        .iter()
        .position(|name| Some(name) == config.selected_strategy.as_ref())
        .map_or(-1, |index| index as i32);
    Ok((version, strategies, selected))
}

fn read_strategies(directory: &Path) -> io::Result<Vec<String>> {
    let mut strategies = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_file() && name.starts_with("general") && name.ends_with(".bat") {
            strategies.push(name);
        }
    }
    strategies.sort_by(|left, right| {
        (left.as_str() != BASE_STRATEGY)
            .cmp(&(right.as_str() != BASE_STRATEGY))
            .then_with(|| natural_sort_cmp(left, right))
            .then_with(|| left.cmp(right))
    });
    Ok(strategies)
}

fn natural_sort_cmp(left: &str, right: &str) -> Ordering {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let mut i = 0usize;
    let mut j = 0usize;

    while i < left_bytes.len() && j < right_bytes.len() {
        let lc = left_bytes[i];
        let rc = right_bytes[j];

        if lc.is_ascii_digit() && rc.is_ascii_digit() {
            let start_i = i;
            let start_j = j;

            while i < left_bytes.len() && left_bytes[i].is_ascii_digit() {
                i += 1;
            }
            while j < right_bytes.len() && right_bytes[j].is_ascii_digit() {
                j += 1;
            }

            let left_num = &left[start_i..i];
            let right_num = &right[start_j..j];
            let left_trim = left_num.trim_start_matches('0');
            let right_trim = right_num.trim_start_matches('0');

            let left_norm = if left_trim.is_empty() { "0" } else { left_trim };
            let right_norm = if right_trim.is_empty() {
                "0"
            } else {
                right_trim
            };

            match left_norm.len().cmp(&right_norm.len()) {
                Ordering::Less => return Ordering::Less,
                Ordering::Greater => return Ordering::Greater,
                Ordering::Equal => match left_norm.cmp(right_norm) {
                    Ordering::Less => return Ordering::Less,
                    Ordering::Greater => return Ordering::Greater,
                    Ordering::Equal => {}
                },
            }

            match left_num.len().cmp(&right_num.len()) {
                Ordering::Less => return Ordering::Less,
                Ordering::Greater => return Ordering::Greater,
                Ordering::Equal => {}
            }

            continue;
        }

        let lc_lower = lc.to_ascii_lowercase();
        let rc_lower = rc.to_ascii_lowercase();
        match lc_lower.cmp(&rc_lower) {
            Ordering::Less => return Ordering::Less,
            Ordering::Greater => return Ordering::Greater,
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
        }
    }

    left_bytes.len().cmp(&right_bytes.len())
}

fn strategy_label(name: &str) -> &str {
    let Some(stem) = name.strip_suffix(".bat") else {
        return name;
    };
    if name == BASE_STRATEGY {
        return "Базовая";
    }
    stem.strip_prefix("general (")
        .and_then(|variant| variant.strip_suffix(')'))
        .filter(|variant| !variant.is_empty())
        .unwrap_or(name)
}

fn is_running() -> bool {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system
        .processes()
        .values()
        .any(|process| versions::is_winws_name(process.name()))
}

fn snapshot(load_lists: bool) -> io::Result<Snapshot> {
    let root = data_root()?;
    let lists_dir = root.join("user-lists");
    let lists = if load_lists {
        USER_LIST_FILES
            .iter()
            .map(|name| match fs::read_to_string(lists_dir.join(name)) {
                Ok(content) => Ok(content),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
                Err(error) => Err(error),
            })
            .collect()
    } else {
        Vec::new()
    };

    let (version, strategies, selected, message) = match read_inventory(&root) {
        Ok((version, strategies, selected)) => (version, strategies, selected, String::new()),
        Err(error) => {
            journal::error("Загрузка настроек обхода", &error);
            (
                String::new(),
                Vec::new(),
                -1,
                "Не удалось загрузить настройки обхода.".into(),
            )
        }
    };
    let directory = (!version.is_empty()).then(|| bypass::directory(&root, &version));
    let (running, external_running) = bypass::status(directory.as_deref());
    Ok(Snapshot {
        running,
        external_running,
        version,
        strategies,
        selected,
        message,
        lists,
        installed: versions::installed(&root),
    })
}

fn refresh(window: &Dashboard, initial: bool) {
    if window.get_loading() {
        return;
    }
    window.set_loading(true);
    let weak = window.as_weak();
    thread::spawn(move || {
        let state = snapshot(initial);
        let start_bypass = initial && autostart::bypass_enabled().unwrap_or(false);
        let _ = weak.upgrade_in_event_loop(move |window| {
            let state = match state {
                Ok(state) => state,
                Err(error) => {
                    journal::error("Загрузка данных ZPRT", &error);
                    window.set_loading(false);
                    window.set_message("Не удалось открыть папку данных ZPRT.".into());
                    return;
                }
            };
            window.set_running(state.running);
            show_external(&window, state.external_running);
            window.set_version(state.version.into());
            window.set_strategy_files(ModelRc::new(VecModel::from(
                state
                    .strategies
                    .iter()
                    .map(|name| SharedString::from(name.as_str()))
                    .collect::<Vec<_>>(),
            )));
            window.set_strategies(ModelRc::new(VecModel::from(
                state
                    .strategies
                    .into_iter()
                    .map(|name| SharedString::from(strategy_label(&name)))
                    .collect::<Vec<_>>(),
            )));
            window.set_selected_strategy(state.selected);
            window.set_message(state.message.into());
            if initial {
                let (lists, errors): (Vec<SharedString>, Vec<bool>) = state
                    .lists
                    .into_iter()
                    .map(|list| match list {
                        Ok(text) => (text.into(), false),
                        Err(error) => {
                            journal::error("Чтение пользовательского списка", &error);
                            ("".into(), true)
                        }
                    })
                    .unzip();
                window.set_drafts(ModelRc::new(VecModel::from(lists.clone())));
                window.set_lists(ModelRc::new(VecModel::from(lists)));
                window.set_list_errors(ModelRc::new(VecModel::from(errors)));
            }
            match state.installed {
                Ok(versions) => {
                    let active = window.get_version();
                    window.set_version_index(
                        versions
                            .iter()
                            .position(|v| v == active.as_str())
                            .map_or(-1, |index| index as i32),
                    );
                    window.set_installed(ModelRc::new(VecModel::from(
                        versions
                            .into_iter()
                            .map(SharedString::from)
                            .collect::<Vec<_>>(),
                    )));
                }
                Err(error) => {
                    journal::error("Чтение установленных версий", &error);
                    window.set_version_message("Не удалось загрузить установленные версии.".into());
                }
            }
            window.set_loading(false);
            if start_bypass && !window.get_running() && !window.get_version().is_empty() {
                run_bypass_action(&window, bypass::Action::Start, None, !launched_at_logon());
            }
        });
    });
}

enum VersionAction {
    Install(versions::Release),
    Select(String),
}

fn run_version_action(window: &Dashboard, action: VersionAction) {
    if window.get_version_busy() || window.get_loading() || window.get_bypass_busy() {
        return;
    }
    window.set_version_busy(true);
    let (progress, failure) = match &action {
        VersionAction::Install(_) => ("Устанавливаем версию…", "Не удалось установить версию."),
        VersionAction::Select(_) => (
            "Переключаем версию…",
            "Не удалось переключить версию. Убедитесь, что обход выключен.",
        ),
    };
    window.set_version_message(progress.into());
    let installing = matches!(action, VersionAction::Install(_));
    let weak = window.as_weak();
    thread::spawn(move || {
        let installing_version = match &action {
            VersionAction::Install(release) => Some(release.version.clone()),
            VersionAction::Select(_) => None,
        };
        let outcome = match action {
            VersionAction::Install(release) => versions::install(&release).map(|()| {
                match bypass::activate_installed(&release.version) {
                    Ok(message) => message,
                    Err(error) => {
                        journal::error("Активация установленной версии", &error);
                        error
                    }
                }
            }),
            VersionAction::Select(version) => versions::select(&version).map(|()| String::new()),
        }
        .map_err(|error| error.to_string());
        let blocked = outcome.is_err()
            && installing_version
                .as_deref()
                .is_some_and(|version| versions::blocked(version).unwrap_or(false));
        let _ = weak.upgrade_in_event_loop(move |window| {
            window.set_version_busy(false);
            match outcome {
                Ok(message) => {
                    if installing {
                        window.set_latest_installed(true);
                        window.set_update_available(false);
                    }
                    window.set_version_message(message.into());
                    refresh(&window, false);
                }
                Err(error) => {
                    journal::error("Установка или переключение версии обхода", &error);
                    if blocked {
                        window.set_latest_blocked(true);
                        window.set_update_available(false);
                        window.set_version_message("".into());
                    } else {
                        window.set_version_message(failure.into());
                    }
                    refresh(&window, false);
                }
            }
        });
    });
}

fn run_bypass_action(
    window: &Dashboard,
    action: bypass::Action,
    strategy: Option<String>,
    show_error_window: bool,
) {
    if window.get_loading() || window.get_bypass_busy() || window.get_version_busy() {
        return;
    }
    window.set_bypass_busy(true);
    window.set_bypass_message("".into());
    let version = window.get_version().to_string();
    let weak = window.as_weak();
    thread::spawn(move || {
        let result = bypass::execute(action, &version, strategy.as_deref());
        let _ = weak.upgrade_in_event_loop(move |window| {
            if let Err(message) = result {
                journal::error("Управление обходом", &message);
                window.set_bypass_message(message.into());
                if show_error_window && !window.window().is_visible() {
                    show_main_window(&window);
                }
            }
            window.set_bypass_busy(false);
            refresh(&window, false);
        });
    });
}

fn show_external(window: &Dashboard, external: bypass::External) {
    window.set_external_running(!external.identity.is_empty());
    window.set_external_identity(external.identity.into());
    window.set_external_description(external.description.into());
}

fn monitor_bypass(window: &Dashboard) -> slint::Timer {
    let timer = slint::Timer::default();
    let weak = window.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(2),
        move || {
            let Some(window) = weak.upgrade() else { return };
            if window.get_loading() || window.get_bypass_busy() {
                return;
            }
            let version = window.get_version();
            let weak = window.as_weak();
            thread::spawn(move || {
                let Ok(root) = data_root() else { return };
                let directory =
                    (!version.is_empty()).then(|| bypass::directory(&root, version.as_str()));
                let (running, external) = bypass::status(directory.as_deref());
                let _ = weak.upgrade_in_event_loop(move |window| {
                    if !window.get_loading()
                        && !window.get_bypass_busy()
                        && window.get_version() == version
                    {
                        if running && external.identity.is_empty() {
                            let index = window.get_selected_strategy();
                            if index >= 0 {
                                if let Some(strategy) =
                                    window.get_strategy_files().row_data(index as usize)
                                {
                                    bypass::hide_console(strategy.as_str());
                                }
                            }
                        }
                        window.set_running(running);
                        show_external(&window, external);
                    }
                });
            });
        },
    );
    timer
}

enum AutostartChange {
    Load,
    App(bool),
    Bypass(bool),
}

fn update_autostart(window: &Dashboard, change: AutostartChange) {
    window.set_autostart_busy(true);
    window.set_autostart_message("".into());
    let weak = window.as_weak();
    thread::spawn(move || {
        let result = match change {
            AutostartChange::Load => {
                // Read independently so a Task Scheduler failure cannot hide the bypass setting.
                let bypass = autostart::bypass_enabled();
                let app = autostart::scheduled(None);
                (
                    Some(app.map_err(|error| error.to_string())),
                    Some(bypass.map_err(|error| error.to_string())),
                )
            }
            AutostartChange::App(value) => (
                Some(autostart::scheduled(Some(value)).map_err(|error| error.to_string())),
                None,
            ),
            AutostartChange::Bypass(value) => (
                None,
                Some(
                    autostart::set_bypass(value)
                        .map(|()| value)
                        .map_err(|error| error.to_string()),
                ),
            ),
        };
        let _ = weak.upgrade_in_event_loop(move |window| {
            if let Some(app) = result.0 {
                match app {
                    Ok(value) => window.set_autostart_app(value),
                    Err(error) => {
                        journal::error("Автозапуск ZPRT", &error);
                        if let AutostartChange::App(value) = change {
                            window.set_autostart_app(!value);
                        }
                        window.set_autostart_message("Не удалось изменить или проверить запуск ZPRT при входе в Windows. Попробуйте открыть ZPRT от имени администратора.".into());
                    }
                }
            }
            if let Some(bypass) = result.1 {
                match bypass {
                    Ok(value) => window.set_autostart_bypass(value),
                    Err(error) => {
                        journal::error("Автозапуск обхода", &error);
                        if let AutostartChange::Bypass(value) = change {
                            window.set_autostart_bypass(!value);
                        }
                        window.set_autostart_message("Не удалось прочитать или сохранить автозапуск обхода.".into());
                    }
                }
            }
            window.set_autostart_busy(false);
        });
    });
}

type LatestRelease = std::sync::Arc<std::sync::Mutex<Option<versions::Release>>>;

fn check_updates(window: &Dashboard, cache: LatestRelease, notify: bool) {
    if window.get_checking_updates() || window.get_version_busy() {
        return;
    }
    window.set_checking_updates(true);
    window.set_update_error("".into());
    let weak = window.as_weak();
    thread::spawn(move || {
        let result = (|| {
            versions::clear_obsolete_blocks()?;
            let release = versions::check()?;
            let blocked = versions::blocked(&release.version)?;
            let installed = versions::installed(&data_root()?)?;
            let available = !blocked
                && installed
                    .first()
                    .is_none_or(|newest| natural_sort_cmp(&release.version, newest).is_gt());
            let already_installed = installed.contains(&release.version);
            Ok::<_, Box<dyn std::error::Error>>((release, available, already_installed, blocked))
        })()
        .map_err(|error| error.to_string());
        let _ = weak.upgrade_in_event_loop(move |window| {
            window.set_checking_updates(false);
            match result {
                Ok((release, available, already_installed, blocked)) => {
                    window.set_latest_version(release.version.as_str().into());
                    window.set_latest_installed(already_installed);
                    window.set_latest_blocked(blocked);
                    window.set_update_available(available);
                    if notify && available {
                        let version = release.version.clone();
                        thread::spawn(move || {
                            if let Err(error) = notifications::notify_update(&version) {
                                journal::error("Отправка уведомления Windows", &error);
                            }
                        });
                    }
                    *cache.lock().unwrap() = Some(release);
                }
                Err(error) => {
                    journal::error("Проверка обновлений обхода", &error);
                    window.set_update_error(
                        "Не удалось проверить обновления. Попробуйте ещё раз.".into(),
                    );
                }
            }
        });
    });
}

fn repaint_window(window: &Dashboard) {
    window.set_restore_frame(!window.get_restore_frame());
    window.window().request_redraw();
}

fn shortcut_letter(code: slint::winit_030::winit::keyboard::KeyCode) -> Option<&'static str> {
    use slint::winit_030::winit::keyboard::KeyCode::*;
    Some(match code {
        KeyA => "a",
        KeyB => "b",
        KeyC => "c",
        KeyD => "d",
        KeyE => "e",
        KeyF => "f",
        KeyG => "g",
        KeyH => "h",
        KeyI => "i",
        KeyJ => "j",
        KeyK => "k",
        KeyL => "l",
        KeyM => "m",
        KeyN => "n",
        KeyO => "o",
        KeyP => "p",
        KeyQ => "q",
        KeyR => "r",
        KeyS => "s",
        KeyT => "t",
        KeyU => "u",
        KeyV => "v",
        KeyW => "w",
        KeyX => "x",
        KeyY => "y",
        KeyZ => "z",
        _ => return None,
    })
}

fn repaint_invalidated_window(window: &Dashboard) {
    use slint::winit_030::{
        winit::{
            event::{ElementState, WindowEvent},
            keyboard::{ModifiersState, PhysicalKey},
            raw_window_handle::{HasWindowHandle, RawWindowHandle},
        },
        EventResult, WinitWindowAccessor,
    };
    use windows_sys::Win32::Graphics::Gdi::GetUpdateRect;

    let weak = window.as_weak();
    let mut modifiers = ModifiersState::empty();
    window.window().on_winit_window_event(move |native, event| {
        match event {
            WindowEvent::ModifiersChanged(state) => modifiers = state.state(),
            WindowEvent::Focused(false) => modifiers = ModifiersState::empty(),
            WindowEvent::KeyboardInput { event, .. }
                if modifiers.control_key() && !modifiers.alt_key() && !modifiers.super_key() =>
            {
                if let PhysicalKey::Code(code) = event.physical_key {
                    if let Some(text) = shortcut_letter(code) {
                        let event = match event.state {
                            ElementState::Pressed => {
                                slint::platform::WindowEvent::KeyPressed { text: text.into() }
                            }
                            ElementState::Released => {
                                slint::platform::WindowEvent::KeyReleased { text: text.into() }
                            }
                        };
                        native.dispatch_event(event);
                        return EventResult::PreventDefault;
                    }
                }
            }
            _ => {}
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            let invalidated = native
                .with_winit_window(|native| {
                    let Ok(handle) = native.window_handle() else {
                        return false;
                    };
                    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                        return false;
                    };
                    // Windows can discard visible pixels without changing the renderer's buffer age.
                    unsafe { GetUpdateRect(handle.hwnd.get() as _, std::ptr::null_mut(), 0) != 0 }
                })
                .unwrap_or(false);
            if invalidated {
                if let Some(window) = weak.upgrade() {
                    window.set_restore_frame(!window.get_restore_frame());
                }
            }
        }
        EventResult::Propagate
    });
}

fn show_main_window(window: &Dashboard) {
    let restoring = !window.window().is_visible();
    if let Err(error) = window.show() {
        journal::error("Открытие окна ZPRT", &error);
    }
    window.window().set_minimized(false);
    if restoring {
        // Windows can clear the software surface while hidden. Dirty the full
        // background so the first frame paints every pixel instead of only changed controls.
        repaint_window(window);
    }
}

fn launched_at_logon() -> bool {
    std::env::args_os().any(|argument| argument == "--autostart")
}

fn save_list(index: usize, previous: &str, text: &str) -> io::Result<()> {
    let directory = data_root()?.join("user-lists");
    fs::create_dir_all(&directory)?;
    let path = directory.join(USER_LIST_FILES[index]);
    let on_disk = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    if on_disk != previous {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "User list changed on disk",
        ));
    }
    let temporary = tempfile::NamedTempFile::new_in(&directory)?;
    fs::write(temporary.path(), text)?;
    temporary.persist(path)?;
    Ok(())
}

fn setup_list_editor(window: &Dashboard) {
    let weak = window.as_weak();
    window.on_edit_list(move |index, text| {
        if let Some(window) = weak.upgrade() {
            window.get_drafts().set_row_data(index as usize, text);
        }
    });
    let weak = window.as_weak();
    window.on_save_list(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let index = index as usize;
        if index >= USER_LIST_FILES.len() || window.get_list_saving()
            || window.get_list_errors().row_data(index) != Some(false)
        {
            return;
        }
        let (Some(text), Some(previous)) = (
            window.get_drafts().row_data(index),
            window.get_lists().row_data(index),
        ) else { return };
        if text == previous { return }
        window.set_list_saving(true);
        window.set_list_message("".into());
        let weak = window.as_weak();
        thread::spawn(move || {
            let result = save_list(index, previous.as_str(), text.as_str());
            let _ = weak.upgrade_in_event_loop(move |window| {
                window.set_list_saving(false);
                match result {
                                        Ok(()) => {
                        window.get_lists().set_row_data(index, text);
                        if window.get_running() {
                            window.set_list_message("Сохранено. Изменения применятся после перезапуска обхода.".into());
                        }
                    }
                    Err(error) => {
                        journal::error("Сохранение пользовательского списка", &error);
                        let message = if error.kind() == io::ErrorKind::AlreadyExists {
                            "Список изменился вне ZPRT. Чтобы загрузить новую копию, откройте приложение заново."
                        } else {
                            "Не удалось сохранить список. Попробуйте ещё раз."
                        };
                        window.set_list_message(message.into());
                    }
                }
            });
        });
    });
}

fn monitor_journal(window: &Dashboard) -> slint::Timer {
    let timer = slint::Timer::default();
    let weak = window.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(2),
        move || {
            let Some(window) = weak.upgrade() else { return };
            if !window.get_journal_open() || !window.window().is_visible() {
                return;
            }
            let text = journal::recent().unwrap_or_else(|_| "Не удалось прочитать журнал.".into());
            if window.get_journal_text().as_str() != text {
                window.set_journal_text(text.into());
            }
        },
    );
    timer
}

fn open_version_tool(window: &Dashboard, service: bool) {
    let context = if service {
        "Открытие служебного меню Zapret"
    } else {
        "Открытие папки активной версии"
    };
    window.set_bypass_message("".into());
    if let Err(error) = bypass::open_active_version(service) {
        journal::error(context, error);
        let message = if service {
            "Не удалось открыть служебное меню Zapret."
        } else {
            "Не удалось открыть папку активной версии."
        };
        window.set_bypass_message(message.into());
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let _instance =
        startup::check(launched_at_logon()).unwrap_or_else(|code| std::process::exit(code));
    if let Err(error) = journal::initialize() {
        eprintln!("Initialize journal: {error}");
    }
    let window = Dashboard::new()?;
    let weak = window.as_weak();
    window.on_clear_journal(move || {
        let Some(window) = weak.upgrade() else { return };
        match journal::clear() {
            Ok(()) => {
                window.set_journal_text("".into());
                window.set_journal_message("".into());
            }
            Err(error) => {
                journal::error("Очистка журнала", error);
                window.set_journal_message("Не удалось очистить журнал.".into());
            }
        }
    });
    let weak = window.as_weak();
    window.on_copy_journal(move || {
        let Some(window) = weak.upgrade() else { return };
        let result = journal::contents()
            .and_then(|text| clipboard_win::set_clipboard_string(&text).map_err(io::Error::other));
        match result {
            Ok(()) => window.set_journal_message("Журнал скопирован.".into()),
            Err(error) => {
                journal::error("Копирование журнала", error);
                window.set_journal_message("Не удалось скопировать журнал.".into());
            }
        }
    });
    repaint_invalidated_window(&window);
    let weak = window.as_weak();
    window.on_open_version_folder(move || {
        if let Some(window) = weak.upgrade() {
            open_version_tool(&window, false);
        }
    });
    let weak = window.as_weak();
    window.on_open_service_menu(move || {
        if let Some(window) = weak.upgrade() {
            open_version_tool(&window, true);
        }
    });
    slint::select_bundled_translation("ru").expect("Russian UI translations are bundled");
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    setup_list_editor(&window);
    refresh(&window, true);
    let latest = std::sync::Arc::new(std::sync::Mutex::new(None::<versions::Release>));
    let weak = window.as_weak();
    let cache = latest.clone();
    window.on_check_version(move || {
        if let Some(window) = weak.upgrade() {
            check_updates(&window, cache.clone(), false);
        }
    });
    let weak = window.as_weak();
    let cache = latest.clone();
    window.on_install_version(move || {
        if let (Some(window), Some(release)) = (weak.upgrade(), cache.lock().unwrap().clone()) {
            run_version_action(&window, VersionAction::Install(release));
        }
    });
    let weak = window.as_weak();
    window.on_select_version(move |version| {
        if let Some(window) = weak.upgrade() {
            run_version_action(&window, VersionAction::Select(version.to_string()));
        }
    });
    let weak = window.as_weak();
    window.on_toggle_bypass(move || {
        if let Some(window) = weak.upgrade() {
            let action = if window.get_running() {
                bypass::Action::Stop
            } else {
                bypass::Action::Start
            };
            run_bypass_action(&window, action, None, true);
        }
    });
    let weak = window.as_weak();
    window.on_restart_bypass(move || {
        if let Some(window) = weak.upgrade() {
            run_bypass_action(&window, bypass::Action::Restart, None, true);
        }
    });
    let weak = window.as_weak();
    window.on_save_strategy(move |name| {
        if let Some(window) = weak.upgrade() {
            run_bypass_action(
                &window,
                bypass::Action::SaveStrategy,
                Some(name.to_string()),
                true,
            );
        }
    });
    let weak = window.as_weak();
    window.on_stop_external(move |identity| {
        if let Some(window) = weak.upgrade() {
            run_bypass_action(
                &window,
                bypass::Action::StopExternal(identity.to_string()),
                None,
                true,
            );
        }
    });
    let weak = window.as_weak();
    window.on_set_app_autostart(move |enabled| {
        if let Some(window) = weak.upgrade() {
            update_autostart(&window, AutostartChange::App(enabled));
        }
    });
    let weak = window.as_weak();
    window.on_set_bypass_autostart(move |enabled| {
        if let Some(window) = weak.upgrade() {
            update_autostart(&window, AutostartChange::Bypass(enabled));
        }
    });
    update_autostart(&window, AutostartChange::Load);
    if let Ok(config) = settings::path()
        .and_then(fs::read)
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).map_err(Into::into))
    {
        window.set_notifications(config["notifyUpdateAvailable"].as_bool().unwrap_or(true));
    }
    let weak = window.as_weak();
    window.on_set_notifications(move |enabled| {
        if let Err(error) = versions::update_config(|config| {
            config.insert("notifyUpdateAvailable".into(), enabled.into());
            Ok(())
        }) {
            journal::error("Сохранение настройки уведомлений", &error);
            if let Some(window) = weak.upgrade() {
                window.set_notifications(!enabled);
                window.set_autostart_message("Не удалось сохранить настройку уведомлений.".into());
            }
        }
    });
    check_updates(&window, latest.clone(), true);
    let update_timer = slint::Timer::default();
    let weak = window.as_weak();
    update_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(3600),
        move || {
            if let Some(window) = weak.upgrade() {
                check_updates(&window, latest.clone(), true);
            }
        },
    );
    let _journal_timer = monitor_journal(&window);
    let _tray = tray::setup(&window);
    let _monitor = monitor_bypass(&window);
    if !launched_at_logon() {
        window.show()?;
    }
    slint::run_event_loop_until_quit()
}
