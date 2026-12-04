<div align="center">

<img src="assets/framewarden.svg" width="112" alt="Framewarden icon">

# Framewarden

**A simple, precise frame limiter for games on Linux and Windows, with a live frame-time graph.**

[![Release](https://img.shields.io/github/v/release/L1p-tech/framewarden)](https://github.com/L1p-tech/framewarden/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Platform: Linux · Windows](https://img.shields.io/badge/platform-Linux%20%C2%B7%20Windows-informational)
![Vulkan · DXVK · VKD3D · Direct3D 11/12](https://img.shields.io/badge/API-Vulkan%20%C2%B7%20DXVK%20%C2%B7%20VKD3D%20%C2%B7%20D3D11%2F12-red)

[Install](#install) · [Usage](#usage) · [How it works](#how-it-works) · [Build](#build-from-source)

</div>

---

## Features

- **Even frame times.** Its own Vulkan layer (Linux) or Direct3D hook (Windows) paces every frame, accurate to the microsecond.
- **Live graph.** Shows frame times while you play, with average, 1% low, jitter and a verdict: *Smooth*, *Minor stutters* or *Stutters*.
- **What reaches the screen (Linux).** A second line shows when frames were really shown, as the driver reports it. The verdict follows that line, and Framewarden tells you when frames snap to the refresh rate because Adaptive Sync is not active.
- **Find the best limit.** One click lets the running game go without a limit for about 20 seconds, then suggests the highest limit it holds in 99 % of the frames: below what the display can show, and a divisor of the refresh rate when Adaptive Sync is off. Your limit comes back, and you decide whether to apply the suggestion.
- **Per-game limits.** Remembers the FPS for each game and switches automatically. On Linux, *Limit every Steam game* in the settings limits Steam games without a launch option.
- **Changes apply live.** Raise or lower the limit while the game runs, no restart needed.
- **Two pacing modes.** *Late* gives the lowest latency, *early* gives the evenest frame times.
- **Less input lag in Proton games.** *Short render queue* stops DXVK and VKD3D-Proton from preparing frames ahead. On AMD cards this can keep the GPU at a low clock, so Framewarden tells you when a game stays well below the limit because of it. Games with AMD Anti-Lag hand the limit to the driver, which waits right before input is read.
- **Game list.** Change or remove the FPS remembered for each game in the settings.
- **Hotkeys.** Toggle the limiter or change the FPS from inside the game.
- **Windows: finds the game by itself.** No setup per game: Framewarden limits the Vulkan or Direct3D game in front and shows an FPS overlay over it. It skips launchers, browsers and chat apps, and stays out of games with anti-cheat.
- **GPU readout.** Shows power draw and temperature (AMD).
- **64- and 32-bit games.** Includes a layer for each (Linux).
- **Optional overlay.** MangoHud on Linux, a built-in FPS overlay on Windows.

## Install

### Ubuntu, Fedora, Debian, openSUSE and others

Download `framewarden-<version>-x86_64.tar.gz` from the [latest release](https://github.com/L1p-tech/framewarden/releases/latest), then run:

```sh
tar xzf framewarden-*-x86_64.tar.gz
cd framewarden-*-x86_64
./install.sh
```

The installer works for the current user only and needs no root. It puts the app in `~/.local/share/framewarden/app`, adds a menu entry and `~/.local/bin/framewarden`, and registers the Vulkan layers. To remove Framewarden, run `./install.sh --uninstall`. Your settings are kept.

> Requires x86_64 and glibc 2.31 or newer (Ubuntu 20.04, Debian 11, Fedora 32 or later).

### Arch Linux, CachyOS, EndeavourOS, Manjaro

```sh
git clone https://github.com/L1p-tech/framewarden.git
cd framewarden/packaging/aur
makepkg -si
```

This installs the app and the layer system-wide. `lib32-framewarden-git` adds the layer for 32-bit games. Framewarden will also be on the AUR as `framewarden-git`.

### Windows 10 and 11

Download `framewarden-<version>-windows-x64-setup.exe` from the [latest release](https://github.com/L1p-tech/framewarden/releases/latest) and run it. It installs for the current user only and needs no admin rights. By default Framewarden starts minimized when you sign in, so it is ready whenever a game starts. Remove it in *Settings → Apps*. Your settings are kept.

If you prefer no installer, `framewarden-<version>-windows-x64.zip` holds the same files. Keep `framewarden_hook.dll` and `framewarden_layer.dll` next to `framewarden.exe`. Framewarden registers its Vulkan layer when it starts, so before deleting the folder, remove the value for `framewarden_layer.json` under `HKEY_CURRENT_USER\Software\Khronos\Vulkan\ImplicitLayers` in the Registry Editor.

> Windows may warn about an unknown publisher, because the files are not code-signed. Choose *More info → Run anyway*.

## Usage

### Linux

1. **Start Framewarden once** from the app menu. This also sets up the Vulkan layer and, on KDE Plasma, the hotkeys.
2. **Add the launch option** in the game's *Properties → Launch Options* in Steam. The app shows the exact line to copy, which also covers the short render queue and the MangoHud overlay:

   ```
   FRAMEWARDEN=1 %command%
   ```

3. **Pick a limit** in the app and start the game. Framewarden remembers the limit per game. The graph fills in as soon as the game draws frames.

To limit every Steam game without a launch option, turn on *Limit every Steam game* in the settings. Games with anti-cheat in their folder are left alone then.

### Windows

1. **Keep Framewarden running**, minimized is fine.
2. **Start the game.** Vulkan games get the limit from Framewarden's Vulkan layer as soon as they draw frames. 64-bit Direct3D 10, 11 and 12 games get it once their window is in front and they have been running for 10 seconds. Nothing needs to be set up per game.
3. **Pick a limit** in the app or with the hotkeys. The FPS overlay shows over the game in borderless or windowed mode, not in exclusive fullscreen.

The Vulkan layer is registered for every Vulkan program of your user, so it sees every game without a start option. It only limits while its own window is in front, and in a game where it finds anti-cheat (EAC, BattlEye, Vanguard and others) it switches itself off at startup. 32-bit games are not supported on Windows yet.

### Hotkeys

| Shortcut | Action |
| --- | --- |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>L</kbd> | Turn the limiter on or off |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>↑</kbd> | Raise the limit by 5 FPS |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>↓</kbd> | Lower the limit by 5 FPS |

On Windows they work in every game while Framewarden runs. On KDE Plasma they are set up for you and work from your next login. On other Linux desktops, bind these commands yourself:

```sh
framewarden --toggle
framewarden --fps-up
framewarden --fps-down
```

### Tips

- **Frame generation:** the limit counts generated frames too. With Lossless Scaling (LSFG), set the limit to 50–60 FPS, because LSFG multiplies it afterwards.
- **Anti-cheat:** Framewarden loads code into the game on both systems. The Vulkan layer is registered for every Vulkan program, though it switches itself off in games where it finds EAC, BattlEye, Vanguard and others (on Linux: anti-cheat in the folder of a Steam game; `FRAMEWARDEN=1` overrides that). Online games may not allow any of this and may ban you. It is meant for single-player games. Check the game's rules first; use at your own risk.

## Compatibility

| | Status |
| --- | --- |
| Linux: Vulkan, DXVK and VKD3D-Proton games | ✅ Supported |
| Linux: 32-bit games | ✅ Supported (separate layer) |
| Linux: KDE Plasma 6, AMD GPUs | ✅ Tested |
| Linux: GNOME, other desktops | ⚠️ Works, hotkeys need manual setup |
| Linux: NVIDIA, Steam Deck, Flatpak Steam | ❔ Untested |
| Windows 11: Vulkan games (Bloodborne PC port), AMD GPUs | ✅ Tested |
| Windows 11: Direct3D 11 games (Hollow Knight), AMD GPUs | ✅ Tested |
| Windows: Direct3D 12 and 10 games, NVIDIA | ❔ Untested |
| Windows: 32-bit games, OpenGL games | ❌ Not limited yet |
| Native OpenGL games on Linux | ❌ Not limited |

## How it works

```mermaid
flowchart LR
    App[Framewarden app] -- target FPS --> Ctl["/dev/shm/framewarden.control"]
    Ctl --> Layer[Vulkan layer in the game]
    Layer -- frame intervals --> Ring["/dev/shm/framewarden-PID"]
    Ring --> App
```

- **The layer** (`layer/`, `VK_LAYER_FRAMEWARDEN_timing`) waits in `vkQueuePresentKHR`. In *late* mode it waits after the present, for the lowest latency. In *early* mode it waits before the present, for the evenest frame times. It sleeps until shortly before the deadline and spins for the rest, which keeps it precise.
- **The app** writes the target to `/dev/shm/framewarden.control`. The layer re-reads it four times per second, so changes apply live. The app reads the frame intervals back from a shared ring buffer and draws the graph.
- **The layer only turns on** in Steam games (Steam sets `SteamGameId`) and in games started with `FRAMEWARDEN=1`; the loader skips it everywhere else. In Steam games it stays out when the app turned that off or when the game's folder holds anti-cheat. `FRAMEWARDEN=1` overrides both, `DISABLE_FRAMEWARDEN=1` keeps it out of one program.
- **Frames on screen** come from `VK_EXT_present_timing` (Mesa 26.1 or newer). DXVK and VKD3D-Proton use it themselves, so the layer only reads along; for other games it turns it on. Under Xwayland the driver reports when the compositor took the frame, natively under Wayland when its first pixel went out. `FRAMEWARDEN_PRESENT_TIMING=0` turns it off.
- **Settings** are stored in `~/.config/framewarden`. MangoHud logs, if you use the overlay, go to `~/.local/share/framewarden/logs`.

On Windows the same pacing code (`pacing/`) runs in two places. The app registers its Vulkan layer (`framewarden_layer.dll`) in `HKCU\Software\Khronos\Vulkan\ImplicitLayers`, so every Vulkan program loads it; it limits only while its own window is in front and not in games with anti-cheat. For Direct3D 10, 11 and 12 games the app waits until the game in front has been running for 10 seconds, then loads `framewarden_hook.dll` into it, which wraps the swap chain's `Present` and `Present1`. The control file and the frame logs live in `%TEMP%`, settings in `%APPDATA%\framewarden`. To keep Framewarden out of one Vulkan program, set `DISABLE_FRAMEWARDEN=1` for it.

## Build from source

```sh
cargo build --release                          # app + 64-bit layer
cargo build --release -p framewarden_layer \
    --target i686-unknown-linux-gnu            # optional: 32-bit layer (Arch: lib32-rust-libs)
cargo test --workspace
```

Keep `libframewarden_layer.so` next to the `framewarden` binary. The app installs the layer manifest itself on start. It also finds the 32-bit layer in `lib32/` next to the binary or in the i686 target directory.

**Windows:** with Rust and the Visual Studio Build Tools (MSVC), `cargo build --release --workspace` builds `framewarden.exe`, `framewarden_hook.dll` and `framewarden_layer.dll`. `packaging/windows/framewarden.iss` builds the installer with Inno Setup 6.

**Portable archive:** `packaging/portable/build.sh` builds a release archive inside the Steam Runtime "sniper" SDK (needs Docker), so it runs on older distributions. The output goes to `dist/`.

## License

[MIT](LICENSE) © 2026 L1p-tech
