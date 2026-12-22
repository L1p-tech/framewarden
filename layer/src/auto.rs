//! Linux: the layer is registered for every Vulkan program of the user, so it
//! decides at startup whether to take part in this process. It does in games
//! started with FRAMEWARDEN=1, and, when the app turned that on, in every
//! Steam game (Steam sets SteamGameId) whose folder holds no anti-cheat. Everything else gets the plain driver.

use std::path::PathBuf;

#[path = "../../src/known.rs"]
#[allow(dead_code)]
mod known;

fn decide(explicit: bool, steam_game: bool, automatic: bool, anti_cheat: bool) -> bool {
    explicit || (steam_game && automatic && !anti_cheat)
}

pub fn wanted() -> bool {
    let explicit = std::env::var_os("FRAMEWARDEN").is_some_and(|v| v == "1");
    let steam_game = std::env::var_os("SteamGameId").is_some_and(|v| !v.is_empty() && v != "0");
    if explicit || !steam_game {
        return decide(explicit, steam_game, true, false);
    }
    // Proton and the Steam runtime point STEAM_COMPAT_INSTALL_PATH at the game's
    // install root directly; native games may live in a subfolder like Binaries/.
    let anti_cheat = match std::env::var_os("STEAM_COMPAT_INSTALL_PATH").filter(|v| !v.is_empty()) {
        Some(dir) => known::anti_cheat_in_dir(&PathBuf::from(dir)).is_some(),
        None => std::env::current_exe().ok().is_some_and(|exe| known::anti_cheat(&[], &exe).is_some()),
    };
    decide(explicit, steam_game, framewarden_pacing::automatic(), anti_cheat)
}

#[cfg(test)]
mod tests {
    use super::decide;

    #[test]
    fn takes_part_in_steam_games_and_when_asked() {
        assert!(decide(true, false, false, true));
        assert!(decide(false, true, true, false));
        assert!(!decide(false, true, false, false));
        assert!(!decide(false, true, true, true));
        assert!(!decide(false, false, true, false));
    }
}
