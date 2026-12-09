# Local tray-icon patch

Source: crates.io `tray-icon` 0.26.1, licensed MIT OR Apache-2.0.

The Windows `TrayIcon::set_tooltip` implementation omitted `apply_guid`
before `Shell_NotifyIconW(NIM_MODIFY)`. Icons registered with a GUID must
use that same GUID in subsequent calls. This copy adds the missing call,
matching `set_icon`, without changing the public API.

Remove the Cargo patch and this directory once an upstream release contains
the fix. The original source and license files are otherwise retained.
