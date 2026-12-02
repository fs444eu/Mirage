//! Mirage Setup: one EXE that installs Mirage for the current user (no administrator rights),
//! updates an installed copy, and, run as Uninstall.exe or with /uninstall, removes it.
//!
//! Installs to %LOCALAPPDATA%\Programs\Mirage, adds Start menu and desktop shortcuts and an
//! entry in Settings > Apps. /S runs without any dialog.

#![windows_subsystem = "windows"]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::core::{GUID, HSTRING, Interface};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDRETRY, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_RETRYCANCEL, MB_YESNO,
    MessageBoxW,
};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

const MIRAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/Mirage.exe"));
const LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/WebView2Loader.dll"));
const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Mirage";
/// The Evergreen WebView2 Runtime's client id in EdgeUpdate.
const WEBVIEW2: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
const WEBVIEW2_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Dialog texts: Russian for Russian / Ukrainian Windows, English otherwise.
struct Text {
    title: &'static str,
    install_ask: &'static str,
    update_ask: &'static str,
    busy: &'static str,
    failed: &'static str,
    no_webview: &'static str,
    done_launch: &'static str,
    uninstall_ask: &'static str,
    uninstalled: &'static str,
}

const RU: Text = Text {
    title: "Установка Mirage",
    install_ask: "Установить Mirage {v}?\n\nПапка: {dir}\nЯрлыки появятся в меню «Пуск» и на рабочем столе.",
    update_ask: "Mirage уже установлен. Обновить до версии {v}?",
    busy: "Не удаётся заменить файлы Mirage: он, похоже, открыт.\nЗакройте Mirage и нажмите «Повторить».",
    failed: "Не удалось установить Mirage:\n{err}",
    no_webview: "Для работы Mirage нужен Microsoft Edge WebView2 Runtime, а он не найден.\nОткрыть страницу загрузки?",
    done_launch: "Mirage установлен. Запустить сейчас?",
    uninstall_ask: "Удалить Mirage?",
    uninstalled: "Mirage удалён.",
};

const EN: Text = Text {
    title: "Mirage Setup",
    install_ask: "Install Mirage {v}?\n\nFolder: {dir}\nShortcuts go to the Start menu and the desktop.",
    update_ask: "Mirage is already installed. Update to version {v}?",
    busy: "Mirage's files can't be replaced: it seems to be open.\nClose Mirage and press Retry.",
    failed: "Mirage could not be installed:\n{err}",
    no_webview: "Mirage needs the Microsoft Edge WebView2 Runtime, which was not found.\nOpen the download page?",
    done_launch: "Mirage is installed. Start it now?",
    uninstall_ask: "Uninstall Mirage?",
    uninstalled: "Mirage has been uninstalled.",
};

fn text() -> &'static Text {
    // Primary language id: 0x19 Russian, 0x22 Ukrainian.
    match unsafe { GetUserDefaultUILanguage() } & 0x3FF {
        0x19 | 0x22 => &RU,
        _ => &EN,
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn message(text: &str, flags: u32) -> i32 {
    let (body, title) = (wide(text), wide(self::text().title));
    unsafe { MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), flags) }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = PathBuf::from(p.to_string().ok()?);
        CoTaskMemFree(Some(p.0 as *const _));
        Some(path)
    }
}

struct Places {
    dir: PathBuf,
    start_menu: Option<PathBuf>,
    desktop: Option<PathBuf>,
}

fn places() -> Places {
    let programs = known_folder(&FOLDERID_UserProgramFiles)
        .or_else(|| env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs")))
        .expect("no LOCALAPPDATA");
    Places {
        dir: programs.join("Mirage"),
        start_menu: known_folder(&FOLDERID_Programs).map(|p| p.join("Mirage.lnk")),
        desktop: known_folder(&FOLDERID_Desktop).map(|p| p.join("Mirage.lnk")),
    }
}

fn shortcut(lnk: &Path, target: &Path, dir: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from("Mirage"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

fn webview2_installed() -> bool {
    let read = |root, path: &str| -> Option<String> {
        RegKey::predef(root).open_subkey_with_flags(path, KEY_READ).ok()?.get_value::<String, _>("pv").ok()
    };
    [
        (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2}")),
        (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2}")),
        (HKEY_CURRENT_USER, format!(r"Software\Microsoft\EdgeUpdate\Clients\{WEBVIEW2}")),
    ]
    .iter()
    .any(|(root, path)| read(*root, path).is_some_and(|v| !v.is_empty() && v != "0.0.0.0"))
}

/// Writes a file, asking to close Mirage while the old one is locked. False: the user gave up.
fn write_retrying(path: &Path, data: &[u8], silent: bool) -> std::io::Result<bool> {
    loop {
        match fs::write(path, data) {
            Ok(()) => return Ok(true),
            Err(e) if !silent && e.raw_os_error() == Some(32) => {
                // ERROR_SHARING_VIOLATION: the file is in use
                if message(text().busy, MB_RETRYCANCEL | MB_ICONWARNING) != IDRETRY {
                    return Ok(false);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

fn install(silent: bool) -> Result<(), String> {
    let t = text();
    let p = places();
    let exe = p.dir.join("Mirage.exe");
    if !silent {
        let ask = if exe.exists() {
            t.update_ask.replace("{v}", VERSION)
        } else {
            t.install_ask.replace("{v}", VERSION).replace("{dir}", &p.dir.display().to_string())
        };
        if message(&ask, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return Ok(());
        }
    }

    fs::create_dir_all(&p.dir).map_err(|e| e.to_string())?;
    for (name, data) in [("Mirage.exe", MIRAGE), ("WebView2Loader.dll", LOADER)] {
        if !write_retrying(&p.dir.join(name), data, silent).map_err(|e| e.to_string())? {
            return Ok(());
        }
    }
    // A copy of this program removes Mirage later (Settings > Apps, or run it directly).
    let uninstaller = p.dir.join("Uninstall.exe");
    let me = env::current_exe().map_err(|e| e.to_string())?;
    if me != uninstaller {
        fs::copy(&me, &uninstaller).map_err(|e| e.to_string())?;
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    for lnk in [&p.start_menu, &p.desktop].into_iter().flatten() {
        shortcut(lnk, &exe, &p.dir).map_err(|e| e.to_string())?;
    }

    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(UNINSTALL_KEY).map_err(|e| e.to_string())?;
    let size_kb = ((MIRAGE.len() + LOADER.len()) / 1024) as u32 + fs::metadata(&me).map_or(0, |m| (m.len() / 1024) as u32);
    let quoted = format!("\"{}\"", uninstaller.display());
    for (name, value) in [
        ("DisplayName", "Mirage".to_string()),
        ("DisplayVersion", VERSION.to_string()),
        ("Publisher", "bpsx444".to_string()),
        ("DisplayIcon", format!("{},0", exe.display())),
        ("InstallLocation", p.dir.display().to_string()),
        ("UninstallString", format!("{quoted} /uninstall")),
        ("QuietUninstallString", format!("{quoted} /uninstall /S")),
    ] {
        key.set_value(name, &value).map_err(|e| e.to_string())?;
    }
    for (name, value) in [("EstimatedSize", size_kb), ("NoModify", 1), ("NoRepair", 1)] {
        key.set_value(name, &value).map_err(|e| e.to_string())?;
    }

    if !silent {
        if !webview2_installed() && message(t.no_webview, MB_YESNO | MB_ICONWARNING) == IDYES {
            let _ = Command::new("explorer").arg(WEBVIEW2_URL).spawn();
        }
        if message(t.done_launch, MB_YESNO | MB_ICONINFORMATION) == IDYES {
            let _ = Command::new(&exe).current_dir(&p.dir).spawn();
        }
    }
    Ok(())
}

fn uninstall(silent: bool) -> Result<(), String> {
    let t = text();
    if !silent && message(t.uninstall_ask, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(());
    }
    let p = places();
    for name in ["Mirage.exe", "WebView2Loader.dll"] {
        let file = p.dir.join(name);
        if file.exists() && !write_retrying(&file, b"", silent).map_err(|e| e.to_string())? {
            return Ok(());
        }
        let _ = fs::remove_file(&file);
    }
    for lnk in [&p.start_menu, &p.desktop].into_iter().flatten() {
        let _ = fs::remove_file(lnk);
    }
    let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(UNINSTALL_KEY);
    // Throw-away profiles a crashed or killed Mirage may have left behind.
    if let Ok(entries) = fs::read_dir(env::temp_dir()) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("mirage-profile-") {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    // Settings and the kept-cookies profile (Mirage's "keep cookies" switch).
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let _ = fs::remove_dir_all(PathBuf::from(local).join("Mirage"));
    }
    if !silent {
        message(t.uninstalled, MB_OK | MB_ICONINFORMATION);
    }
    // This program runs from the folder it removes: let cmd delete it once we have exited.
    let _ = Command::new("cmd")
        .raw_arg(format!("/c ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"", p.dir.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).map(|a| a.to_ascii_lowercase()).collect();
    let silent = args.iter().any(|a| a == "/s" || a == "--silent");
    let named_uninstall = env::current_exe().ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("Uninstall.exe")))
        .unwrap_or(false);
    let result = if named_uninstall || args.iter().any(|a| a == "/uninstall" || a == "--uninstall") {
        uninstall(silent)
    } else {
        install(silent)
    };
    if let Err(err) = result {
        if !silent {
            message(&text().failed.replace("{err}", &err), MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}
