use std::{io, ptr::null};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE},
    System::Threading::CreateMutexW,
    UI::{
        Shell::IsUserAnAdmin,
        WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
    },
};

pub struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn show_error(title: &str, message: &str) {
    let title = wide(title);
    let message = wide(message);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

pub fn check(autostart: bool) -> Result<Instance, i32> {
    if unsafe { IsUserAnAdmin() } == 0 {
        show_error(
            "Недостаточно прав",
            "Для работы ZPRT App требуются права администратора.\nПерезапустите приложение от имени администратора.",
        );
        return Err(1);
    }

    let name = wide("Global\\com.timur.zprtapp.single_instance");
    let (handle, error) = unsafe {
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        (handle, GetLastError())
    };
    if handle.is_null() {
        crate::journal::error(
            "Проверка экземпляра ZPRT",
            io::Error::from_raw_os_error(error as i32),
        );
        show_error(
            "Не удалось открыть ZPRT App",
            "Не удалось проверить, запущено ли приложение.",
        );
        return Err(1);
    }
    let instance = Instance(handle);
    if error == ERROR_ALREADY_EXISTS {
        if autostart {
            return Err(0);
        }
        show_error(
            "ZPRT App уже запущен",
            "Откройте ZPRT App через его значок в области уведомлений Windows.",
        );
        return Err(1);
    }
    Ok(instance)
}
