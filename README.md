<div align="center">

<img src="assets/framewarden.svg" width="112" alt="Framewarden icon">

# Framewarden

**A simple, precise frame limiter for Linux games, with a live frame-time graph.**

[![Release](https://img.shields.io/github/v/release/L1p-tech/framewarden)](https://github.com/L1p-tech/framewarden/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-informational)
![Vulkan · DXVK · VKD3D](https://img.shields.io/badge/API-Vulkan%20%C2%B7%20DXVK%20%C2%B7%20VKD3D-red)

[Install](#install) · [Usage](#usage) · [How it works](#how-it-works) · [Build](#build-from-source)

</div>

---

## Features

- **Even frame times.** Its own Vulkan layer paces every frame, accurate to the microsecond.
- **Live graph.** Shows frame times while you play, with average, 1% low, jitter and a verdict: *Smooth*, *Minor stutters* or *Stutters*.
- **Per-game limits.** Remembers the FPS for each game and switches automatically.
- **Changes apply live.** Raise or lower the limit while the game runs, no restart needed.
- **Two pacing modes.** *Late* gives the lowest latency, *early* gives the evenest frame times.
- **Less input lag in Proton games.** *Short render queue* stops DXVK and VKD3D-Proton from preparing frames ahead. Games with AMD Anti-Lag hand the limit to the driver, which waits right before input is read.
- **Game list.** Change or remove the FPS remembered for each game in the settings.
- **Hotkeys.** Toggle the limiter or change the FPS from inside the game.
- **GPU readout.** Shows power draw and temperature (AMD).
- **64- and 32-bit games.** Includes a layer for each.
- **Optional MangoHud overlay.** Turn it on in the settings if you want it.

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

## Usage

1. **Start Framewarden once** from the app menu. This also sets up the Vulkan layer and, on KDE Plasma, the hotkeys.
2. **Add the launch option in Steam.** Go to the game's *Properties → Launch Options* and enter:
   ```
   FRAMEWARDEN=1 %command%
   ```
3. **Pick a limit** in the app and start the game. The graph fills in as soon as the game draws frames.

The app shows the exact launch option to copy, including the MangoHud part if the overlay is on.

### Hotkeys

| Shortcut | Action |
| --- | --- |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>L</kbd> | Turn the limiter on or off |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>↑</kbd> | Raise the limit by 5 FPS |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>↓</kbd> | Lower the limit by 5 FPS |

On KDE Plasma these are set up for you and work from your next login. On other desktops, bind these commands yourself:

```sh
framewarden --toggle
framewarden --fps-up
framewarden --fps-down
```

### Tips

- **Frame generation:** the limit counts generated frames too. With Lossless Scaling (LSFG), set the limit to 50–60 FPS, because LSFG multiplies it afterwards.
- **Anti-cheat:** the launch option loads a Vulkan layer into the game. Online games with anti-cheat (EAC, BattlEye) may not allow that. Check the game's rules first; use at your own risk.

## Compatibility

| | Status |
| --- | --- |
| Vulkan, DXVK and VKD3D-Proton games | ✅ Supported |
| 32-bit games | ✅ Supported (separate layer) |
| KDE Plasma 6, AMD GPUs | ✅ Tested |
| GNOME, other desktops | ⚠️ Works, hotkeys need manual setup |
| NVIDIA, Steam Deck, Flatpak Steam | ❔ Untested |
| Native OpenGL games | ❌ Not limited |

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
- **The layer only turns on** for games started with `FRAMEWARDEN=1`. Everything else runs untouched.
- **Settings** are stored in `~/.config/framewarden`. MangoHud logs, if you use the overlay, go to `~/.local/share/framewarden/logs`.

## Build from source

```sh
cargo build --release                          # app + 64-bit layer
cargo build --release -p framewarden_layer \
    --target i686-unknown-linux-gnu            # optional: 32-bit layer (Arch: lib32-rust-libs)
cargo test --workspace
```

Keep `libframewarden_layer.so` next to the `framewarden` binary. The app installs the layer manifest itself on start. It also finds the 32-bit layer in `lib32/` next to the binary or in the i686 target directory.

**Portable archive:** `packaging/portable/build.sh` builds a release archive inside the Steam Runtime "sniper" SDK (needs Docker), so it runs on older distributions. The output goes to `dist/`.

## License

[MIT](LICENSE) © 2026 L1p-tech
