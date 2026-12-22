//! Windows: programs Framewarden keeps away from. Shared by the app, which
//! loads its hook into Direct3D games (src/inject.rs), and the Vulkan layer,
//! which is registered for every Vulkan program (layer/src/host.rs, which
//! includes this file by path).

use std::path::Path;

/// Parts of module and folder names that point to anti-cheat.
const ANTI_CHEAT: &[&str] = &[
    "easyanticheat", "battleye", "beclient", "eaanticheat", "vanguard", "vgk.sys", "xigncode", "gameguard", "npgg",
    "anticheatexpert", "mhyprot", "faceit", "denuvo anti-cheat",
];

/// Programs that draw with Direct3D or Vulkan but are not games.
const NOT_GAMES: &[&str] = &[
    "framewarden.exe", "explorer.exe", "steam.exe", "steamwebhelper.exe", "discord.exe", "vesktop.exe", "spotify.exe",
    "chrome.exe", "msedge.exe", "firefox.exe", "zen.exe", "brave.exe", "opera.exe", "vivaldi.exe", "obs64.exe",
    "epicgameslauncher.exe", "eadesktop.exe", "galaxyclient.exe", "battle.net.exe", "ubisoftconnect.exe", "capy.exe",
    "heroic.exe", "playnite.desktopapp.exe", "playnite.fullscreenapp.exe", "code.exe", "devenv.exe", "wezterm-gui.exe",
    "windowsterminal.exe", "searchhost.exe", "startmenuexperiencehost.exe", "textinputhost.exe",
    "applicationframehost.exe", "shellexperiencehost.exe", "systemsettings.exe", "lockapp.exe", "widgets.exe",
    "snippingtool.exe", "screenclippinghost.exe", "photos.exe", "microsoft.photos.exe", "slack.exe", "teams.exe",
    "ms-teams.exe", "zoom.exe", "obsidian.exe", "notion.exe", "whatsapp.exe", "telegram.exe", "signal.exe",
    "vlc.exe", "mpv.exe", "mpc-hc64.exe", "mpc-be64.exe", "potplayermini64.exe", "blender.exe", "unity.exe",
    "unrealeditor.exe", "radeonsoftware.exe", "nvidia app.exe", "msiafterburner.exe", "rtss.exe",
];
/// Name prefixes of tool suites with many small programs.
const NOT_GAME_PREFIXES: &[&str] = &["powertoys"];
/// Modules of browser engines: Electron and CEF apps (chat, notes, launchers)
/// draw with Direct3D through them, games do not.
const BROWSER_ENGINES: &[&str] = &["libcef.dll", "libglesv2.dll"];

/// Whether a program is known not to be a game, by its lower-case file name
/// and lower-case module names.
pub fn not_a_game(exe_name: &str, modules: &[String]) -> bool {
    NOT_GAMES.contains(&exe_name)
        || NOT_GAME_PREFIXES.iter().any(|p| exe_name.starts_with(p))
        || modules.iter().any(|m| BROWSER_ENGINES.contains(&m.as_str()))
}

fn anti_cheat_name(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    if lower == "vgk" {
        return Some("vgk".to_owned());
    }
    ANTI_CHEAT.iter().find(|ac| lower.contains(*ac)).map(|ac| (*ac).to_owned())
}

/// Checks a single directory (such as a known game install root) for anti-cheat files or folders.
#[cfg_attr(windows, allow(dead_code))]
pub fn anti_cheat_in_dir(dir: &Path) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find_map(|e| anti_cheat_name(&e.file_name().to_string_lossy()))
}

/// Anti-cheat among the loaded modules or in the game's folder. Kernel
/// drivers and modules loaded later are not visible in the module list, but
/// their files usually sit next to the game.
pub fn anti_cheat(modules: &[String], exe: &Path) -> Option<String> {
    if let Some(ac) = modules.iter().find_map(|m| anti_cheat_name(m)) {
        return Some(ac);
    }
    // Unreal games keep the executable in <Game>/Binaries/Win64, anti-cheat
    // folders sit in the game's root four levels up; the store's library
    // folder that holds all games is never searched.
    const LIBRARIES: &[&str] = &["common", "steamapps", "epic games", "games", "program files", "program files (x86)"];
    exe.ancestors()
        .skip(1)
        .take(4)
        .take_while(|dir| dir.file_name().is_some_and(|n| !LIBRARIES.contains(&n.to_string_lossy().to_lowercase().as_str())))
        .find_map(anti_cheat_in_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_anti_cheat_by_module_and_folder() {
        assert_eq!(anti_cheat(&["easyanticheat_eos.dll".to_owned()], Path::new("C:\\x\\game.exe")).as_deref(), Some("easyanticheat"));
        assert_eq!(anti_cheat(&["vgk.sys".to_owned()], Path::new("C:\\x\\game.exe")).as_deref(), Some("vgk.sys"));
        assert_eq!(anti_cheat(&["my_vgk_audio.dll".to_owned()], Path::new("C:\\x\\game.exe")), None);
        let dir = std::env::temp_dir().join(format!("framewarden-ac-test-{}", std::process::id()));
        let bin = dir.join("Game").join("Binaries").join("Win64");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.join("EasyAntiCheat")).unwrap();
        assert_eq!(anti_cheat(&[], &bin.join("Game-Win64-Shipping.exe")).as_deref(), Some("easyanticheat"));
        assert_eq!(anti_cheat_in_dir(&dir).as_deref(), Some("easyanticheat"));
        assert_eq!(anti_cheat_in_dir(&bin), None);
        std::fs::remove_dir_all(dir.join("EasyAntiCheat")).unwrap();
        assert_eq!(anti_cheat(&["d3d11.dll".to_owned()], &bin.join("Game-Win64-Shipping.exe")), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn spots_programs_that_are_not_games() {
        assert!(not_a_game("slack.exe", &[]));
        assert!(not_a_game("powertoys.peek.ui.exe", &[]));
        assert!(not_a_game("someapp.exe", &["d3d11.dll".to_owned(), "libglesv2.dll".to_owned()]));
        assert!(!not_a_game("hollow_knight.exe", &["d3d11.dll".to_owned()]));
    }
}
