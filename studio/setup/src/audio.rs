//! Optional bundled BlackShark audio setup. The per-user installation runs
//! normally; only this fixed, embedded system-wide component is elevated.

#[cfg(not(windows))]
use openrazer_studio_core::t;

#[cfg(audio_payload)]
const APO: Option<&[u8]> = Some(include_bytes!(concat!(env!("OUT_DIR"), "/EqualizerAPO-x64-1.4.2.exe")));
#[cfg(not(audio_payload))]
const APO: Option<&[u8]> = None;
#[cfg(audio_payload)]
const DYNAMICS: Option<&[u8]> = Some(include_bytes!(concat!(env!("OUT_DIR"), "/OpenRazerDynamics2.dll")));
#[cfg(not(audio_payload))]
const DYNAMICS: Option<&[u8]> = None;

pub fn has_payload() -> bool { APO.is_some() && DYNAMICS.is_some() }

pub fn pe_machine(bytes: &[u8]) -> Option<u16> {
    if bytes.get(..2)? != b"MZ" { return None; }
    let offset = u32::from_le_bytes(bytes.get(60..64)?.try_into().ok()?) as usize;
    let header = bytes.get(offset..offset.checked_add(6)?)?;
    if &header[..4] != b"PE\0\0" { return None; }
    Some(u16::from_le_bytes(header[4..6].try_into().ok()?))
}

pub fn payload_valid() -> bool {
    match (APO, DYNAMICS) {
        (None, None) => true,
        // The official NSIS installer is a 32-bit bootstrap for x64 APO.
        (Some(apo), Some(plugin)) => matches!(pe_machine(apo), Some(0x14c | 0x8664)) && pe_machine(plugin) == Some(0x8664),
        _ => false,
    }
}

#[cfg(any(windows, test))]
fn write_plugin(directory: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::fs;
    use std::io::Write;
    let destination = directory.join("OpenRazerDynamics2.dll");
    if fs::read(&destination).is_ok_and(|current| current == bytes) { return Ok(()); }
    // The destination may be loaded by Windows. An atomic replacement either
    // succeeds or leaves the existing copy intact for a retry after reboot.
    let temp = directory.join(format!("OpenRazerDynamics2-{}-{}.tmp", std::process::id(), serial()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
    let written = (|| { file.write_all(bytes)?; file.sync_all() })();
    drop(file);
    let result = written.and_then(|_| fs::rename(&temp, &destination));
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result?;
    if fs::read(&destination)? != bytes { return Err(std::io::Error::other("installed plugin differs from the payload")); }
    Ok(())
}

#[cfg(any(windows, test))]
fn serial() -> u128 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() }

#[cfg(windows)]
mod win {
    use super::{pe_machine, serial, write_plugin, APO, DYNAMICS};
    use crate::ops::known_folder;
    use openrazer_studio_core::{t, tf};
    use std::fs;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, FOLDERID_ProgramFiles, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NOASYNC};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, SW_SHOWNORMAL};
    use winreg::{enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY}, RegKey};

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> { value.encode_wide().chain(std::iter::once(0)).collect() }

    fn program_files() -> Result<PathBuf, String> {
        known_folder(&FOLDERID_ProgramFiles).and_then(|path| path.canonicalize().ok()).ok_or_else(|| t("Could not locate the Windows Program Files folder.").into())
    }

    struct InstalledApo { directory: PathBuf, selector: PathBuf }

    // The registry key is written by APO's administrator installer. Restrict
    // any elevated write or executable launch to its real Program Files path.
    fn installed(root: &Path) -> Result<Option<InstalledApo>, String> {
        let key = match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SOFTWARE\EqualizerAPO", KEY_READ | KEY_WOW64_64KEY) {
            Ok(key) => key,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let folder: String = key.get_value("InstallPath").map_err(|e| e.to_string())?;
        let config: String = key.get_value("ConfigPath").map_err(|e| e.to_string())?;
        let directory = PathBuf::from(folder).canonicalize().map_err(|e| e.to_string())?;
        if directory == root || !directory.starts_with(root) || !Path::new(&config).join("config.txt").is_file() {
            return Err(t("Equalizer APO must be installed in Program Files with a valid configuration. Repair its installation and run this setup again.").into());
        }
        let dll = directory.join("EqualizerAPO.dll");
        if !regular(&dll) || fs::read(&dll).ok().and_then(|bytes| pe_machine(&bytes)) != Some(0x8664) {
            return Err(t("An x64 Equalizer APO installation is required.").into());
        }
        let selector = ["DeviceSelector.exe", "Configurator.exe"].iter().map(|name| directory.join(name)).find(|path| regular(path))
            .ok_or_else(|| t("Equalizer APO's Device Selector is missing. Repair Equalizer APO first.").to_string())?;
        Ok(Some(InstalledApo { directory, selector }))
    }

    fn regular(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.file_attributes() & 0x400 == 0)
    }

    fn plugins(apo: &InstalledApo) -> Result<PathBuf, String> {
        let path = apo.directory.join("VSTPlugins");
        match fs::create_dir(&path) {
            Ok(()) => {},
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error.to_string()),
        }
        // Refuse a redirected directory; DLLs loaded by the audio engine must
        // stay in the protected APO installation.
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir() && meta.file_attributes() & 0x400 == 0)
            || path.canonicalize().ok().as_deref() != Some(path.as_path()) {
            return Err(t("The Equalizer APO plugin folder is redirected. Repair Equalizer APO first.").into());
        }
        let plugin = path.join("OpenRazerDynamics2.dll");
        if fs::symlink_metadata(&plugin).is_ok() && !regular(&plugin) {
            return Err(t("The OpenRazer Dynamics plugin path is redirected.").into());
        }
        Ok(path)
    }

    fn qt_process(path: &Path) -> Command {
        let mut command = Command::new(path);
        if let Some(parent) = path.parent() { command.current_dir(parent); }
        // Other Qt programs can export plugin paths incompatible with APO's
        // own bundled Qt runtime. Use its own adjacent platform plugins.
        command.env_remove("QT_PLUGIN_PATH").env_remove("QT_QPA_PLATFORM_PLUGIN_PATH").env_remove("QT_QPA_PLATFORM");
        command
    }

    fn install_apo(root: &Path, bytes: &[u8]) -> Result<(), String> {
        // Staging is inside the administrator-writable Program Files folder,
        // never a predictable executable in a normal user's temp directory.
        let staging = root.join(format!("OpenRazer-Audio-Setup-{}-{}", std::process::id(), serial()));
        fs::create_dir(&staging).map_err(|e| e.to_string())?;
        let installer = staging.join("EqualizerAPO-x64-1.4.2.exe");
        let result = (|| {
            let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&installer).map_err(|e| e.to_string())?;
            file.write_all(bytes).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
            drop(file);
            // Use the official interactive installer, including its endpoint
            // selector. Silent mode still opens that selector on APO 1.4.2.
            let status = qt_process(&installer).status().map_err(|e| e.to_string())?;
            if status.success() { Ok(()) } else { Err(tf("Equalizer APO setup ended with {}.", &[&status])) }
        })();
        let _ = fs::remove_file(&installer);
        let _ = fs::remove_dir(&staging);
        result
    }

    /// Runs on the UAC-approved child process, never accepting arbitrary
    /// payload or destination arguments from the non-elevated caller.
    pub fn elevated() -> Result<(), String> {
        let (Some(apo_bytes), Some(dynamics)) = (APO, DYNAMICS) else { return Err(t("This installer has no audio components inside it.").into()) };
        let root = program_files()?;
        let existing = installed(&root)?;
        let fresh = existing.is_none();
        let apo = match existing {
            Some(apo) => apo,
            None => {
                install_apo(&root, apo_bytes)?;
                installed(&root)?.ok_or_else(|| t("Equalizer APO did not finish installing.").to_string())?
            }
        };
        let folder = plugins(&apo)?;
        write_plugin(&folder, dynamics).map_err(|e| tf("Could not install OpenRazer Dynamics: {}. If the file is in use, restart Windows and run Repair.", &[&e]))?;
        // A fresh APO install opens its own selector. For an existing install
        // let the owner attach the headset endpoints using the official tool.
        if !fresh {
            let status = qt_process(&apo.selector).status().map_err(|e| e.to_string())?;
            if !status.success() { return Err(tf("Equalizer APO's Device Selector ended with {}.", &[&status])); }
        }
        Ok(())
    }

    pub fn install() -> Result<(), String> {
        if !super::has_payload() { return Err(t("This installer has no audio components inside it.").into()); }
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let root = program_files()?;
        let file = wide(current.as_os_str());
        // ShellExecute uses a regular DOS working directory, whereas the
        // canonical root is used below only for security checks.
        let working = known_folder(&FOLDERID_ProgramFiles).ok_or_else(|| t("Could not locate the Windows Program Files folder.").to_string())?;
        let directory = wide(working.as_os_str());
        let verb = wide(std::ffi::OsStr::new("runas"));
        let argument = wide(std::ffi::OsStr::new("--audio-component"));
        let mut request: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        request.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        request.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        request.lpVerb = verb.as_ptr();
        request.lpFile = file.as_ptr();
        request.lpParameters = argument.as_ptr();
        request.lpDirectory = directory.as_ptr();
        request.nShow = SW_SHOWNORMAL;
        let started = unsafe { ShellExecuteExW(&mut request) } != 0;
        if !started || request.hProcess.is_null() {
            return Err(t("Audio setup was not started. Studio is installed. Run Repair to retry with administrator approval.").into());
        }
        let mut code = 1u32;
        let ok = unsafe {
            let ok = WaitForSingleObject(request.hProcess, INFINITE) == WAIT_OBJECT_0 && GetExitCodeProcess(request.hProcess, &mut code) != 0;
            CloseHandle(request.hProcess);
            ok
        };
        if !ok || code != 0 { return Err(t("Audio setup did not finish. Studio is installed. Run Repair to retry the audio components.").into()); }
        let apo = installed(&root)?.ok_or_else(|| t("Equalizer APO did not finish installing.").to_string())?;
        if !DYNAMICS.is_some_and(|bytes| fs::read(apo.directory.join("VSTPlugins/OpenRazerDynamics2.dll")).is_ok_and(|current| current == bytes)) {
            return Err(t("OpenRazer Dynamics could not be verified after installation.").into());
        }
        Ok(())
    }

    pub fn report_error(error: &str) {
        let error = wide(std::ffi::OsStr::new(error));
        let title = wide(std::ffi::OsStr::new(t("OpenRazer Studio Setup")));
        unsafe { MessageBoxW(std::ptr::null_mut(), error.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR); }
    }
}

#[cfg(windows)]
pub use win::{elevated, install, report_error};
#[cfg(not(windows))]
pub fn install() -> Result<(), String> { Err(t("This installer has no audio components inside it.").into()) }
#[cfg(not(windows))]
pub fn elevated() -> Result<(), String> { install() }
#[cfg(not(windows))]
pub fn report_error(error: &str) { eprintln!("{error}"); }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pe_header_checks_architecture_and_rejects_truncated_files() {
        let mut bytes = vec![0; 128];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        assert_eq!(pe_machine(&bytes), Some(0x8664));
        assert_eq!(pe_machine(&bytes[..65]), None);
        bytes[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_machine(&bytes), None);
    }

    #[test]
    fn plugin_install_repair_and_retry_preserve_other_plugins() {
        let dir = std::env::temp_dir().join(format!("openrazer-plugin-test-{}-{}", std::process::id(), serial()));
        std::fs::create_dir(&dir).unwrap();
        let external = dir.join("OtherPlugin.dll");
        std::fs::write(&external, b"other").unwrap();
        let plugin = dir.join("OpenRazerDynamics2.dll");
        write_plugin(&dir, b"initial").unwrap();
        write_plugin(&dir, b"initial").unwrap();
        write_plugin(&dir, b"updated").unwrap();
        assert_eq!(std::fs::read(&plugin).unwrap(), b"updated");
        assert_eq!(std::fs::read(&external).unwrap(), b"other");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_file(plugin).unwrap();
        std::fs::remove_file(external).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[cfg(audio_payload)]
    #[test]
    fn bundled_dynamics_copies_and_repairs_exact_binary() {
        assert!(has_payload() && payload_valid());
        let root = std::env::temp_dir().join(format!("openrazer-bundle-dynamics-{}-{}", std::process::id(), serial()));
        std::fs::create_dir(&root).unwrap();
        let bytes = DYNAMICS.unwrap();
        write_plugin(&root, bytes).unwrap();
        let path = root.join("OpenRazerDynamics2.dll");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::write(&path, b"damaged").unwrap();
        write_plugin(&root, bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
