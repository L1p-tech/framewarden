//! Linux: the layer is registered for every Vulkan program of the user, so it
//! decides at startup whether to take part in this process. It does in games
//! started with FRAMEWARDEN=1, and in every Steam game (Steam sets
//! SteamGameId) unless the app turned that off or the game's folder holds
//! anti-cheat. Everything else gets the plain driver.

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
    // Proton and the Steam runtime tell where the game is installed; native games run from there.
    let install = std::env::var_os("STEAM_COMPAT_INSTALL_PATH")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok()?.parent().map(PathBuf::from));
    let anti_cheat = install.is_some_and(|dir| known::anti_cheat(&[], &dir.join("game.exe")).is_some());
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
