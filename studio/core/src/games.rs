//! Installed games, from the launchers' local installation records. Discovery
//! is read-only and bounded; no game is started, modified or contacted online.

use std::collections::HashSet;
#[cfg(any(windows, test))]
use std::collections::BTreeMap;
use std::fs;
#[cfg(any(windows, test))]
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub name: String,
    pub source: &'static str,
    pub directory: PathBuf,
    pub executables: Vec<PathBuf>,
    pub cover: Option<PathBuf>,
}

#[cfg(any(windows, test))]
const MAX_METADATA: u64 = 4 * 1024 * 1024;
const MAX_GAMES: usize = 1024;

#[cfg(any(windows, test))]
fn read_text(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(MAX_METADATA + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_METADATA { return None; }
    String::from_utf8(bytes).ok().map(|text| text.trim_start_matches('\u{feff}').to_owned())
}

/// Case-insensitive Windows path identity, also accepting the extended DOS
/// prefix returned by canonicalize. Keep it independent of the filesystem so
/// a temporarily missing disk does not change a saved rule's identity.
pub fn path_key(path: &Path) -> String {
    let name = path.to_string_lossy().replace('/', "\\");
    name.strip_prefix("\\\\?\\").unwrap_or(&name).trim_end_matches('\\').to_lowercase()
}

fn local_directory(path: &Path) -> bool {
    if !path.is_absolute() || path.parent().is_none() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
        let drive = match prefix.kind() { Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive, _ => return false };
        let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
        // Only local drives, including removable game libraries. Mapped
        // network drives are not scanned by this local discovery feature.
        let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
        if !matches!(kind, 2 | 3 | 5 | 6) { return false; }
    }
    // A broad root from a broken installation record must not become a scan.
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "USERPROFILE"] {
        if std::env::var_os(var).is_some_and(|p| path_key(Path::new(&p)) == path_key(path)) { return false; }
    }
    path.is_dir()
}

#[cfg(any(windows, test))]
fn join_relative(root: &Path, relative: &str) -> Option<PathBuf> {
    let relative = Path::new(relative);
    if relative.as_os_str().is_empty() || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(root.join(relative))
}

fn is_exe(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

fn helper(path: &Path) -> bool {
    let name = path.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    ["unins", "uninstall", "crashreport", "crashpad", "vcredist", "dxsetup", "easyanticheat", "install", "setup", "unitycrash", "dotnet", "cef_", "wgc_api"].iter().any(|prefix| name.starts_with(prefix))
        || name.ends_with("errormonitor")
}

fn private_directory(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "_commonredist" | "redist" | "redistributables" | "prerequisites" | "directx" | "easyanticheat" | "battleye" | "__installer" | "installer" | "support" | "docs" | "engine" | "content" | "node_modules" | "game_metadata") || name.ends_with("_data")
}

fn regular_entry(entry: &fs::DirEntry) -> bool {
    if entry.file_type().map_or(true, |kind| kind.is_symlink()) { return false; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points can lead outside the game or loop.
        if entry.metadata().map_or(true, |meta| meta.file_attributes() & 0x400 != 0) { return false; }
    }
    true
}

fn executable_candidates(root: &Path, preferred: Option<PathBuf>, running: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    let mut visited = 0;
    while let Some((directory, depth)) = pending.pop() {
        let Ok(entries) = fs::read_dir(directory) else { continue };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 16_000 { break; }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && depth < 6 && !private_directory(&entry.file_name().to_string_lossy()) && regular_entry(&entry) {
                pending.push((path, depth + 1));
            } else if kind.is_file() && is_exe(&path) && !helper(&path) && regular_entry(&entry) {
                let size = entry.metadata().map_or(0, |m| m.len());
                found.push((path, size));
            }
        }
        if visited > 16_000 { break; }
    }
    // A running game is the strongest evidence; launch manifests are next.
    // Remaining executables are candidates, not an asserted launch target.
    let root_key = path_key(root) + "\\";
    let mut candidates: Vec<_> = running.iter().filter(|p| path_key(p).starts_with(&root_key) && is_exe(p) && !helper(p)).cloned().collect();
    if let Some(path) = preferred.filter(|p| path_key(p).starts_with(&root_key) && is_exe(p) && p.is_file() && !helper(p)) {
        candidates.push(path);
    }
    found.sort_by(|(a, size_a), (b, size_b)| size_b.cmp(size_a).then_with(|| a.cmp(b)));
    candidates.extend(found.into_iter().map(|(path, _)| path));
    let mut seen = HashSet::new();
    candidates.retain(|p| seen.insert(path_key(p)));
    candidates.truncate(48);
    candidates
}

#[cfg(any(windows, test))]
#[derive(Debug)]
enum Vdf { Text(String), Object(BTreeMap<String, Vdf>) }

#[cfg(any(windows, test))]
impl Vdf {
    fn object(&self) -> Option<&BTreeMap<String, Vdf>> { if let Self::Object(value) = self { Some(value) } else { None } }
    fn text(&self) -> Option<&str> { if let Self::Text(value) = self { Some(value) } else { None } }
}

/// Steam's text KeyValues format. Consume quoted keys and values, braces and
/// line comments. Unknown escapes remain literal (older paths use single \).
#[cfg(any(windows, test))]
fn vdf(text: &str) -> Option<BTreeMap<String, Vdf>> {
    fn word(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
        let ch = chars.next()?;
        if ch != '"' {
            let mut word = ch.to_string();
            while chars.peek().is_some_and(|c| !c.is_whitespace() && *c != '{' && *c != '}') { word.push(chars.next()?); }
            return Some(word);
        }
        let mut word = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(word),
                '\\' if matches!(chars.peek(), Some('\\' | '"')) => word.push(chars.next()?),
                _ => word.push(ch),
            }
        }
        None
    }
    fn skip(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        loop {
            while chars.peek().is_some_and(|c| c.is_whitespace()) { chars.next(); }
            let mut probe = chars.clone();
            if probe.next() != Some('/') || probe.next() != Some('/') { break; }
            for ch in chars.by_ref() { if ch == '\n' { break; } }
        }
    }
    fn object(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, depth: usize) -> Option<BTreeMap<String, Vdf>> {
        if depth > 16 { return None; }
        let mut items = BTreeMap::new();
        loop {
            skip(chars);
            match chars.peek() {
                None => return (depth == 0).then_some(items),
                Some('}') if depth > 0 => { chars.next(); return Some(items); }
                Some('{' | '}') => return None,
                _ => {}
            }
            let key = word(chars)?.to_ascii_lowercase();
            skip(chars);
            let value = if chars.peek() == Some(&'{') {
                chars.next(); Vdf::Object(object(chars, depth + 1)?)
            } else {
                if chars.peek() == Some(&'}') { return None; }
                Vdf::Text(word(chars)?)
            };
            items.insert(key, value);
        }
    }
    object(&mut text.chars().peekable(), 0)
}

#[derive(Debug)]
struct Installation {
    name: String,
    source: &'static str,
    directory: PathBuf,
    launch: Option<PathBuf>,
    cover: Option<PathBuf>,
}

#[cfg(any(windows, test))]
fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let mut roots = vec![steam.to_path_buf()];
    if let Some(data) = read_text(&steam.join("steamapps/libraryfolders.vdf")).and_then(|text| vdf(&text)) {
        if let Some(libraries) = data.get("libraryfolders").and_then(Vdf::object) {
            for (key, value) in libraries {
                if key.parse::<u32>().is_err() { continue; }
                if let Some(path) = value.text().or_else(|| value.object()?.get("path")?.text()) { roots.push(path.into()); }
            }
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|p| local_directory(p) && seen.insert(path_key(p)));
    roots
}

#[cfg(any(windows, test))]
fn steam_games(steam: &Path) -> Vec<Installation> {
    let mut games = Vec::new();
    if !local_directory(steam) { return games; }
    for library in steam_libraries(steam) {
        let apps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&apps) else { continue };
        for entry in entries.flatten().take(MAX_GAMES * 2) {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = file.strip_prefix("appmanifest_").and_then(|s| s.strip_suffix(".acf")).filter(|id| id.parse::<u32>().is_ok() && *id != "228980") else { continue };
            if !regular_entry(&entry) { continue; }
            let Some(data) = read_text(&entry.path()).and_then(|text| vdf(&text)) else { continue };
            let Some(state) = data.get("appstate").and_then(Vdf::object) else { continue };
            let (Some(name), Some(folder)) = (state.get("name").and_then(Vdf::text), state.get("installdir").and_then(Vdf::text)) else { continue };
            let Some(directory) = join_relative(&apps.join("common"), folder) else { continue };
            let cache = steam.join("appcache/librarycache");
            let cover = [cache.join(id).join("header.jpg"), cache.join(id).join("library_600x900.jpg"), cache.join(format!("{id}_header.jpg"))].into_iter().find(|p| p.is_file());
            games.push(Installation { name: name.into(), source: "Steam", directory, launch: None, cover });
        }
    }
    games
}

#[cfg(any(windows, test))]
fn epic_games(manifests: &Path) -> Vec<Installation> {
    if !local_directory(manifests) { return Vec::new(); }
    let Ok(entries) = fs::read_dir(manifests) else { return Vec::new() };
    entries.flatten().take(MAX_GAMES * 2).filter_map(|entry| {
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("item")) || !regular_entry(&entry) { return None; }
        let data: serde_json::Value = serde_json::from_str(&read_text(&path)?).ok()?;
        if data["bIsIncompleteInstall"] == true || data["bIsExecutable"] == false { return None; }
        let directory = PathBuf::from(data["InstallLocation"].as_str()?);
        let launch = join_relative(&directory, data["LaunchExecutable"].as_str()?);
        let name = data["DisplayName"].as_str()?.to_owned();
        Some(Installation { name, source: "Epic Games", directory, launch, cover: None })
    }).collect()
}

#[cfg(windows)]
fn windows_installations() -> Vec<Installation> {
    use winreg::{enums::*, RegKey};
    let mut result = Vec::new();
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let steam = user.open_subkey("Software\\Valve\\Steam").and_then(|key| key.get_value::<String, _>("SteamPath"))
        .or_else(|_| machine.open_subkey_with_flags("Software\\Valve\\Steam", KEY_READ | KEY_WOW64_32KEY).and_then(|key| key.get_value("InstallPath")));
    if let Ok(steam) = steam { result.extend(steam_games(Path::new(&steam))); }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        result.extend(epic_games(&PathBuf::from(program_data).join("Epic/EpicGamesLauncher/Data/Manifests")));
    }
    // Use known game-publisher installation records, not the entire installed
    // applications list. This includes standalone titles such as World of Tanks.
    for (root, flags) in [(&machine, KEY_READ | KEY_WOW64_32KEY), (&machine, KEY_READ | KEY_WOW64_64KEY), (&user, KEY_READ)] {
        if let Ok(gog) = root.open_subkey_with_flags("Software\\GOG.com\\Games", flags) {
            for id in gog.enum_keys().flatten().take(MAX_GAMES) {
                let Ok(key) = gog.open_subkey(&id) else { continue };
                let (Ok(name), Ok(folder)) = (key.get_value::<String, _>("gameName"), key.get_value::<String, _>("path")) else { continue };
                let directory = PathBuf::from(folder);
                let launch = key.get_value::<String, _>("exe").ok().map(PathBuf::from).and_then(|p| if p.is_absolute() { Some(p) } else { join_relative(&directory, &p.to_string_lossy()) });
                result.push(Installation { name, source: "GOG", directory, launch, cover: None });
            }
        }
        // Ubisoft's game-specific records use the installation id as the key;
        // the folder's name is useful even without an uninstall display name.
        if let Ok(ubisoft) = root.open_subkey_with_flags("Software\\Ubisoft\\Launcher\\Installs", flags) {
            for id in ubisoft.enum_keys().flatten().take(MAX_GAMES) {
                let Ok(key) = ubisoft.open_subkey(&id) else { continue };
                let Ok(folder) = key.get_value::<String, _>("InstallDir") else { continue };
                let directory = PathBuf::from(folder);
                let name = key.get_value::<String, _>("DisplayName").ok().or_else(|| directory.file_name().map(|name| name.to_string_lossy().into_owned()));
                if let Some(name) = name { result.push(Installation { name, source: "Ubisoft", directory, launch: None, cover: None }); }
            }
        }
        if let Ok(ea) = root.open_subkey_with_flags("Software\\Electronic Arts\\EA Games", flags) {
            for name in ea.enum_keys().flatten().take(MAX_GAMES) {
                let Ok(key) = ea.open_subkey(&name) else { continue };
                let folder = key.get_value::<String, _>("Install Dir").or_else(|_| key.get_value::<String, _>("InstallDir"));
                if let Ok(folder) = folder { result.push(Installation { name, source: "EA", directory: folder.into(), launch: None, cover: None }); }
            }
        }
        let Ok(uninstall) = root.open_subkey_with_flags("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall", flags) else { continue };
        for id in uninstall.enum_keys().flatten().take(8192) {
            let Ok(key) = uninstall.open_subkey(&id) else { continue };
            let Ok(publisher) = key.get_value::<String, _>("Publisher") else { continue };
            let publisher = publisher.to_ascii_lowercase();
            let source = if publisher.contains("wargaming") { "Wargaming" }
                else if publisher.contains("blizzard entertainment") { "Battle.net" }
                else if publisher.contains("ubisoft") { "Ubisoft" }
                else if publisher.contains("electronic arts") { "EA" }
                else if publisher.contains("riot games") { "Riot Games" }
                else if publisher.contains("gog.com") { "GOG" }
                else { continue };
            let (Ok(name), Ok(folder)) = (key.get_value::<String, _>("DisplayName"), key.get_value::<String, _>("InstallLocation")) else { continue };
            if name.trim().is_empty() || folder.trim().is_empty() || ["ea app", "origin", "ubisoft connect", "uplay", "battle.net", "blizzard app", "riot client", "wargaming.net game center", "gog galaxy"].iter().any(|n| name.eq_ignore_ascii_case(n)) { continue; }
            let directory = PathBuf::from(folder.trim_matches('"'));
            let launch = key.get_value::<String, _>("DisplayIcon").ok().map(|s| PathBuf::from(s.trim_end_matches(",0").trim_matches('"')));
            result.push(Installation { name, source, directory, launch, cover: None });
        }
    }
    result
}

fn build_library(installations: Vec<Installation>, running: &[PathBuf]) -> Vec<Game> {
    let mut games = Vec::new();
    let mut seen = HashSet::new();
    for install in installations {
        if games.len() == MAX_GAMES { break; }
        if install.name.trim().is_empty() || !local_directory(&install.directory) || !seen.insert(path_key(&install.directory)) { continue; }
        let executables = executable_candidates(&install.directory, install.launch, running);
        games.push(Game { name: install.name, source: install.source, directory: install.directory, executables, cover: install.cover });
    }
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.directory.cmp(&b.directory)));
    games
}

/// Call from a background worker; a slow or disconnected drive should not
/// block the Studio UI. Discovery never changes the foreground app rules.
pub fn discover() -> Vec<Game> {
    #[cfg(windows)]
    let installs = windows_installations();
    #[cfg(not(windows))]
    let installs = Vec::new();
    let running: Vec<_> = crate::process::list(true).into_iter().filter_map(|p| p.path).collect();
    build_library(installs, &running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_library_formats_and_escaped_paths() {
        let parsed = vdf(r#""libraryfolders" { "0" { "path" "D:\\SteamLibrary" "apps" { "1" "40" } } // comment
            "1" "E:\Games" }"#).unwrap();
        let folders = parsed["libraryfolders"].object().unwrap();
        assert_eq!(folders["0"].object().unwrap()["path"].text(), Some(r"D:\SteamLibrary"));
        assert_eq!(folders["1"].text(), Some(r"E:\Games"));
        assert!(vdf(r#""AppState" { "name" "broken""#).is_none());
        assert!(join_relative(Path::new("games"), "../other").is_none());
    }

    #[test]
    fn recognizes_bounded_candidates_and_deduplicates_installations() {
        let root = std::env::temp_dir().join(format!("openrazer-game-test-{}", std::process::id()));
        let steam = root.join("steam");
        let library = root.join("library");
        let directory = library.join("steamapps/common/Test Game");
        fs::create_dir_all(directory.join("bin")).unwrap();
        fs::create_dir_all(directory.join("_CommonRedist")).unwrap();
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::write(steam.join("steamapps/libraryfolders.vdf"), format!("\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}", library.display().to_string().replace('\\', "\\\\"))).unwrap();
        fs::write(library.join("steamapps/appmanifest_123.acf"), r#""AppState" { "name" "Test Game" "installdir" "Test Game" }"#).unwrap();
        let game_exe = directory.join("bin/game.exe");
        fs::write(&game_exe, b"game").unwrap();
        fs::write(directory.join("launcher.exe"), b"larger launcher").unwrap();
        fs::write(directory.join("_CommonRedist/setup.exe"), b"setup").unwrap();
        fs::write(directory.join("bin/WargamingErrorMonitor.exe"), b"helper").unwrap();
        fs::write(directory.join("bin/cef_subprocess.exe"), b"helper").unwrap();
        let mut installs = steam_games(&steam);
        let epic = root.join("epic");
        fs::create_dir(&epic).unwrap();
        fs::write(epic.join("test.item"), serde_json::json!({"DisplayName":"Duplicate", "InstallLocation":directory, "LaunchExecutable":"bin/game.exe"}).to_string()).unwrap();
        fs::write(epic.join("incomplete.item"), serde_json::json!({"DisplayName":"Incomplete", "InstallLocation":directory, "LaunchExecutable":"bin/game.exe", "bIsIncompleteInstall":true}).to_string()).unwrap();
        installs.extend(epic_games(&epic));
        assert_eq!(installs.len(), 2);
        assert_eq!(installs[1].launch.as_ref().map(|p| path_key(p)), Some(path_key(&game_exe)));
        let games = build_library(installs, std::slice::from_ref(&game_exe));
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name, "Test Game");
        assert_eq!(games[0].executables, vec![game_exe, directory.join("launcher.exe")]);
        fs::remove_dir_all(root).unwrap();
    }
}
