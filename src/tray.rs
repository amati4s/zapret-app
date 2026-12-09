use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, ComponentHandle, Model, Timer, TimerMode};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

use super::{journal, show_main_window, Dashboard};

// Stable Windows shell identity. Keep this value across application releases.
const TRAY_GUID: u128 = 0x7d638b21_1067_4dd1_a34c_8f26fc95b602;

const STRATEGY: &str = "zprt:strategy:";

fn busy(window: &Dashboard) -> bool {
    window.get_loading() || window.get_version_busy() || window.get_bypass_busy()
}

fn menu(window: &Dashboard) -> tray_icon::menu::Result<Menu> {
    let menu = Menu::new();
    let running = window.get_running();
    let busy = busy(window);
    let can_start = !busy && !window.get_external_running() && window.get_selected_strategy() >= 0;
    menu.append(&MenuItem::with_id(
        "zprt:open",
        "Открыть ZPRT App",
        true,
        None,
    ))?;
    menu.append(&PredefinedMenuItem::separator())?;
    if running {
        menu.append(&MenuItem::with_id(
            "zprt:restart",
            "Перезапустить обход",
            can_start,
            None,
        ))?;
    }
    let title = if running {
        "Выключить обход"
    } else {
        "Включить обход"
    };
    menu.append(&MenuItem::with_id(
        "zprt:toggle",
        title,
        !busy && (running || can_start),
        None,
    ))?;
    let strategies = window.get_strategies();
    let files = window.get_strategy_files();
    if strategies.row_count() > 0 {
        let submenu = Submenu::new("Стратегия", true);
        for (index, name) in strategies.iter().enumerate() {
            let Some(file) = files.row_data(index) else {
                continue;
            };
            let selected = index as i32 == window.get_selected_strategy();
            let title = if selected {
                format!("✓ {name}")
            } else {
                name.to_string()
            };
            let id = format!("{STRATEGY}{}|{file}", window.get_version());
            submenu.append(&MenuItem::with_id(id, title, !busy && !selected, None))?;
        }
        menu.append(&submenu)?;
    }
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id("zprt:quit", "Выход", !busy, None))?;
    Ok(menu)
}

fn icon(running: bool) -> Result<Icon, tray_icon::BadIcon> {
    let color = if running {
        [108, 203, 154, 255]
    } else {
        [160, 160, 160, 255]
    };
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0i32..32 {
        for x in 0i32..32 {
            let radius = (2 * x - 31).pow(2) + (2 * y - 31).pow(2);
            rgba.extend(if radius <= 22 * 22 {
                color
            } else if radius <= 24 * 24 {
                [32, 32, 32, 255]
            } else {
                [0; 4]
            });
        }
    }
    Icon::from_rgba(rgba, 32, 32)
}

fn tooltip(running: bool) -> &'static str {
    if running {
        "ZPRT App · Обход запущен"
    } else {
        "ZPRT App · Обход выключен"
    }
}

fn register(window: &Dashboard) -> Result<TrayIcon, Box<dyn std::error::Error>> {
    let running = window.get_running();
    let tray = TrayIconBuilder::new()
        .with_guid(TRAY_GUID)
        .with_menu(Box::new(menu(window)?))
        .with_menu_on_left_click(false)
        .with_icon(icon(running)?)
        .with_tooltip(tooltip(running))
        .build()?;
    // The builder can succeed even if NIM_ADD failed. Query the shell before hiding the window.
    if tray.rect().is_none() {
        return Err("Windows не подтвердила регистрацию значка".into());
    }
    Ok(tray)
}

fn activate_window(window: &Dashboard) {
    show_main_window(window);
    window
        .window()
        .with_winit_window(|native| native.focus_window());
}

pub fn setup(window: &Dashboard) -> Rc<Timer> {
    let tray = Rc::new(RefCell::new(None::<TrayIcon>));
    let icon_running = Rc::new(std::cell::Cell::new(None::<bool>));
    let tooltip_running = Rc::new(std::cell::Cell::new(None::<bool>));
    let weak = window.as_weak();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = weak.upgrade_in_event_loop(|window| activate_window(&window));
        }
    }));
    let weak = window.as_weak();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = weak.upgrade_in_event_loop(move |window| match event.id.0.as_str() {
            "zprt:open" => activate_window(&window),
            "zprt:toggle" => window.invoke_toggle_bypass(),
            "zprt:restart" => window.invoke_restart_bypass(),
            "zprt:quit" if !busy(&window) => {
                let _ = slint::quit_event_loop();
            }
            id => {
                if let Some((version, file)) =
                    id.strip_prefix(STRATEGY).and_then(|id| id.split_once('|'))
                {
                    if version == window.get_version().as_str() {
                        window.invoke_save_strategy(file.into());
                    }
                }
            }
        });
    }));
    let weak = window.as_weak();
    let current = tray.clone();
    let last_icon_running = icon_running.clone();
    let last_tooltip_running = tooltip_running.clone();
    let last_error = RefCell::new(None::<String>);
    window.on_tray_state_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        let current = current.borrow();
        let Some(tray) = current.as_ref() else { return };
        let running = window.get_running();
        let mut errors = Vec::new();
        if last_icon_running.get() != Some(running) {
            let result = icon(running)
                .map_err(|error| error.to_string())
                .and_then(|icon| tray.set_icon(Some(icon)).map_err(|error| error.to_string()));
            match result {
                Ok(()) => last_icon_running.set(Some(running)),
                Err(error) => errors.push(format!("Картинка значка: {error}")),
            }
        }
        if last_tooltip_running.get() != Some(running) {
            match tray.set_tooltip(Some(tooltip(running))) {
                Ok(()) => last_tooltip_running.set(Some(running)),
                Err(error) => errors.push(format!("Подсказка значка: {error}")),
            }
        }
        match menu(&window) {
            Ok(menu) => tray.set_menu(Some(Box::new(menu))),
            Err(error) => errors.push(format!("Меню значка: {error}")),
        }
        let error = (!errors.is_empty()).then(|| errors.join("; "));
        if *last_error.borrow() != error {
            if let Some(error) = &error {
                journal::error("Обновление значка ZPRT в трее", error);
            }
            *last_error.borrow_mut() = error;
        }
    });
    let current = tray.clone();
    window.window().on_close_requested(move || {
        if current.borrow().is_none() {
            let _ = slint::quit_event_loop();
        }
        CloseRequestResponse::HideWindow
    });

    let timer = Rc::new(Timer::default());
    let timer_weak = Rc::downgrade(&timer);
    let weak = window.as_weak();
    let attempts = std::cell::Cell::new(0);
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        let Some(window) = weak.upgrade() else { return };
        match register(&window) {
            Ok(icon) => {
                *tray.borrow_mut() = Some(icon);
                icon_running.set(Some(window.get_running()));
                tooltip_running.set(Some(window.get_running()));
                if let Some(timer) = timer_weak.upgrade() {
                    timer.stop();
                }
            }
            Err(error) => {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 30 {
                    if let Some(timer) = timer_weak.upgrade() {
                        timer.stop();
                    }
                    journal::error("Регистрация значка ZPRT в трее", error);
                    show_main_window(&window);
                }
            }
        }
    });
    timer
}
