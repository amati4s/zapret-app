use super::{data_root, read_inventory, versions};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub enum Action {
    Start,
    Stop,
    Restart,
    SaveStrategy,
    StopExternal(String),
}

pub fn directory(root: &Path, version: &str) -> PathBuf {
    root.join("zapret").join(version)
}

fn processes(directory: Option<&Path>) -> (System, Vec<Pid>) {
    let mut system = System::new();
    let expected = directory.and_then(|path| path.canonicalize().ok());
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new().with_exe(UpdateKind::Always),
    );
    let pids = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            let expected = expected.as_ref()?;
            let actual = process.exe()?;
            if !versions::is_winws_name(process.name()) {
                return None;
            }
            actual
                .canonicalize()
                .ok()?
                .starts_with(expected)
                .then_some(*pid)
        })
        .collect();
    (system, pids)
}

pub struct External {
    pub description: String,
    pub identity: String,
    pids: Vec<Pid>,
}

fn external_processes(system: &System, owned: &[Pid]) -> External {
    let mut processes: Vec<_> = system
        .processes()
        .iter()
        .filter(|(pid, process)| versions::is_winws_name(process.name()) && !owned.contains(pid))
        .collect();
    processes.sort_by_key(|(pid, _)| pid.as_u32());
    let mut description = Vec::new();
    let mut identity = Vec::new();
    let mut pids = Vec::new();
    for (pid, process) in processes {
        let path = process
            .exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "Путь недоступен".into());
        if !description.contains(&path) {
            description.push(path.clone());
        }
        identity.push(format!("{pid}:{}:{path}", process.start_time()));
        pids.push(*pid);
    }
    External {
        description: description.join("\n"),
        identity: identity.join("\n"),
        pids,
    }
}

pub fn status(directory: Option<&Path>) -> (bool, External) {
    let (system, owned) = processes(directory);
    (!owned.is_empty(), external_processes(&system, &owned))
}

fn stop_external(directory: Option<&Path>, identity: &str) -> Result<(), String> {
    let (system, owned) = processes(directory);
    let current = external_processes(&system, &owned);
    if current.identity.is_empty() {
        return Ok(());
    }
    if current.identity != identity {
        return Err(
            "Список процессов изменился. Проверьте его и подтвердите остановку ещё раз.".into(),
        );
    }
    for pid in current.pids {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if status(directory).1.identity.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("Другой экземпляр обхода всё ещё работает. Возможно, нужны права администратора или процесс запускается повторно.".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
}

pub fn running(directory: &Path) -> bool {
    !processes(Some(directory)).1.is_empty()
}

pub fn hide_console(strategy: &str) {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible, ShowWindowAsync, SW_HIDE,
        },
    };

    unsafe extern "system" fn hide(hwnd: HWND, context: LPARAM) -> i32 {
        // EnumWindows invokes this callback synchronously with a pointer to the expected title.
        let expected = unsafe { &*(context as *const String) };
        let mut class = [0u16; 64];
        let mut title = [0u16; 512];
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let length = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) as usize;
            if String::from_utf16_lossy(&class[..length]) != "ConsoleWindowClass" {
                return 1;
            }
            let length = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) as usize;
            let title = String::from_utf16_lossy(&title[..length]);
            if title.eq_ignore_ascii_case(expected)
                || title
                    .to_ascii_lowercase()
                    .ends_with(&format!(": {expected}"))
            {
                ShowWindowAsync(hwnd, SW_HIDE);
            }
        }
        1
    }

    let Some(stem) = Path::new(strategy)
        .file_stem()
        .and_then(|name| name.to_str())
    else {
        return;
    };
    let expected = format!("zapret: {stem}").to_ascii_lowercase();
    unsafe {
        EnumWindows(Some(hide), &expected as *const String as LPARAM);
    }
}

fn wait_for(directory: &Path, state: bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if running(directory) == state {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn stop(directory: &Path) -> Result<(), String> {
    let (system, pids) = processes(Some(directory));
    for pid in pids {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
    if wait_for(directory, false, Duration::from_secs(3)) {
        Ok(())
    } else {
        Err(
            "Не удалось выключить обход. Попробуйте запустить ZPRT App от имени администратора."
                .into(),
        )
    }
}

fn prepare(root: &Path, directory: &Path, strategy: &str) -> io::Result<()> {
    if !strategy
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b" ()_-.,".contains(&byte))
        || !directory.join(strategy).is_file()
        || !versions::has_winws(directory)?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid strategy or missing winws.exe / winws2.exe",
        ));
    }
    let lists = directory.join("lists");
    fs::create_dir_all(&lists)?;
    for name in super::USER_LIST_FILES {
        let contents = match fs::read(root.join("user-lists").join(name)) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        fs::write(lists.join(name), contents)?;
    }
    Ok(())
}

fn start(directory: &Path, strategy: &str) -> Result<(), String> {
    let mut child = Command::new("cmd.exe")
        .args(["/D", "/C"])
        .raw_arg(format!("call \"{strategy}\""))
        .current_dir(directory)
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|error| {
            super::journal::error("Запуск обхода", &error);
            "Не удалось запустить выбранную стратегию.".to_string()
        })?;
    // Reap the batch process even if it outlives the startup check.
    thread::spawn(move || {
        let _ = child.wait();
    });
    if wait_for(directory, true, Duration::from_secs(8)) {
        hide_console(strategy);
        Ok(())
    } else {
        Err("Обход не запустился. Попробуйте другую стратегию или запустите ZPRT App от имени администратора.".into())
    }
}

pub fn execute(
    action: Action,
    expected_version: &str,
    strategy: Option<&str>,
) -> Result<(), String> {
    let root = data_root().map_err(|_| "Не удалось открыть папку данных ZPRT.")?;
    if let Action::StopExternal(identity) = &action {
        let version = read_inventory(&root)
            .map(|(version, _, _)| version)
            .unwrap_or_default();
        if version != expected_version {
            return Err("Активная версия изменилась. Проверьте список процессов ещё раз.".into());
        }
        let directory = (!version.is_empty()).then(|| directory(&root, &version));
        return stop_external(directory.as_deref(), identity);
    }
    let (version, strategies, selected) =
        read_inventory(&root).map_err(|_| "Не удалось загрузить настройки обхода.".to_string())?;
    if version.is_empty() || version != expected_version {
        return Err("Выберите версию компонента обхода.".into());
    }
    let directory = directory(&root, &version);
    if matches!(action, Action::Stop) {
        return stop(&directory);
    }
    let previous = usize::try_from(selected)
        .ok()
        .and_then(|index| strategies.get(index));
    let changing = matches!(action, Action::SaveStrategy);
    let strategy = if changing {
        let name = strategies
            .iter()
            .find(|name| Some(name.as_str()) == strategy)
            .ok_or("Выбранная стратегия больше недоступна.")?;
        if Some(name) == previous {
            return Ok(());
        }
        name
    } else {
        previous.ok_or("Выберите стратегию обхода.")?
    };

    let (own, external) = status(Some(&directory));
    let restart = matches!(action, Action::Restart) || (changing && own);
    let launch = !changing || restart;
    if launch {
        if !external.identity.is_empty() {
            return Err(
                "Другой экземпляр обхода уже запущен. Выключите его перед запуском.".into(),
            );
        }
        if own && matches!(action, Action::Start) {
            return Ok(());
        }
        prepare(&root, &directory, strategy).map_err(|error| {
            super::journal::error("Подготовка обхода", &error);
            "Не удалось подготовить обход. Проверьте установку компонента.".to_string()
        })?;
    }
    if changing {
        versions::update_config(|config| {
            if config.get("activeVersion").and_then(|value| value.as_str()) != Some(&version) {
                return Err(io::Error::other("Active version changed"));
            }
            config.insert("selectedStrategy".into(), serde_json::json!(strategy));
            Ok(())
        })
        .map_err(|error| {
            super::journal::error("Сохранение стратегии", &error);
            "Не удалось сохранить стратегию.".to_string()
        })?;
    }
    if !launch {
        return Ok(());
    }
    if restart {
        stop(&directory)?;
        if super::is_running() {
            return Err("Другой экземпляр обхода уже запущен.".into());
        }
    }
    start(&directory, strategy)
}

pub fn activate_installed(new_version: &str) -> Result<String, String> {
    let root = data_root().map_err(|_| "Версия установлена, но папка данных недоступна.")?;
    let (previous, _, _) = read_inventory(&root)
        .map_err(|_| "Версия установлена, но не удалось прочитать настройки обхода.")?;
    if !versions::installed(&root).is_ok_and(|versions| versions.iter().any(|v| v == new_version)) {
        return Err("Версия установлена, но недоступна для выбора.".into());
    }

    let previous_dir = (!previous.is_empty()).then(|| directory(&root, &previous));
    let (was_running, external) = status(previous_dir.as_deref());
    if !external.identity.is_empty() {
        return Err(
            "Версия установлена. Остановите другой экземпляр обхода, чтобы переключиться.".into(),
        );
    }
    if let Some(directory) = previous_dir.as_ref().filter(|_| was_running) {
        stop(directory).map_err(|message| format!("Версия установлена. {message}"))?;
    }

    if let Err(error) = versions::select(new_version) {
        super::journal::error("Выбор установленной версии", &error);
        if was_running {
            if let Err(error) = execute(Action::Start, &previous, None) {
                return Err(format!(
                    "Версия установлена, но переключиться не удалось. {error}"
                ));
            }
        }
        return Err("Версия установлена, но переключиться на неё не удалось.".into());
    }

    if was_running {
        execute(Action::Start, new_version, None)
            .map_err(|message| format!("Новая версия выбрана. {message}"))?;
        Ok("Новая версия выбрана, обход перезапущен.".into())
    } else {
        Ok("Новая версия установлена и выбрана.".into())
    }
}

pub fn open_active_version(service: bool) -> io::Result<()> {
    let root = data_root()?;
    let (version, _, _) = read_inventory(&root)?;
    let directory = directory(&root, &version);
    if version.is_empty() || !directory.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Active version directory unavailable",
        ));
    }
    if service {
        if !directory.join("service.bat").is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "service.bat missing",
            ));
        }
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        Command::new("cmd.exe")
            .args(["/D", "/C", "service.bat"])
            .creation_flags(CREATE_NEW_CONSOLE)
            .current_dir(directory)
            .spawn()?;
    } else {
        Command::new("explorer.exe").arg(directory).spawn()?;
    }
    Ok(())
}
