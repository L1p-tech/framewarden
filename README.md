# Framewarden

A simple, precise frame limiter for Linux with a live frame-time graph.

## How it works

- `layer/` is a small Vulkan layer (`VK_LAYER_FRAMEWARDEN_timing`). It limits the frame rate in
  `vkQueuePresentKHR` ("late" waits after present for the lowest latency, "early" waits before
  present for the most even frame times) and publishes every frame interval in `/dev/shm`.
- The app writes the target to `/dev/shm/framewarden.control`; the layer re-reads it a few times
  per second, so changes apply live in running games. The app reads the frame intervals back and
  shows a live graph with average, 1% low and jitter.
- Games are started with the launch option `FRAMEWARDEN=1 %command%`; the layer is only active with it.
- On start the app installs `~/.local/share/vulkan/implicit_layer.d/framewarden_layer.json`, pointing at
  `libframewarden_layer.so` next to the app binary.
- Optional: with the overlay turned on, the launch option also starts MangoHud (limit set to 0) for its
  overlay and recorded measurements (`Shift_L+F2`, logs in `~/.local/share/framewarden/logs`).

## Limits

- Built on the developer's system; other distributions need a build in the Steam Runtime SDK (older glibc).

## Install

Arch Linux and derivatives (CachyOS, EndeavourOS, Manjaro): `packaging/aur/PKGBUILD` builds a package that
installs the app and the layer system-wide:

```
git clone https://github.com/L1p-tech/framewarden.git
cd framewarden/packaging/aur
makepkg -si
```

It will also be published to the AUR as `framewarden-git`.

Other distributions (Ubuntu, Fedora, Debian, openSUSE …, glibc 2.31 or newer): build the portable
archive with `packaging/portable/build.sh` (needs Docker; it compiles inside the Steam Runtime
"sniper" SDK), then unpack it and run the installer. It installs for the current user only, no root needed:

```
tar xzf framewarden-0.1.0-x86_64.tar.gz
cd framewarden-0.1.0-x86_64
./install.sh            # ./install.sh --uninstall removes it again
```

The app lands in `~/.local/share/framewarden/app`, with a launcher, `~/.local/bin/framewarden` and the
Vulkan layer manifests for 64- and 32-bit games.

## Build

```
cargo build --release
cargo build --release -p framewarden_layer
# optional, layer for 32-bit games (Arch: lib32-rust-libs)
cargo build --release -p framewarden_layer --target i686-unknown-linux-gnu
cargo test --workspace
```

The app installs the layer manifest from `layer/framewarden_layer.json.in` itself; keep
`libframewarden_layer.so` next to the `framewarden` binary.

## Usage

1. Build both parts (see above) and start the app once: `target/release/framewarden`. It installs the
   Vulkan layer manifest and, on KDE Plasma, the default hotkeys.
2. In Steam, set a game's launch options to `FRAMEWARDEN=1 %command%`.
3. Pick a limit in the app; it applies live while the game runs.

Hotkeys (KDE Plasma, active from the next login): Alt+Shift+L limiter on/off, Alt+Shift+Up/Down ±5 FPS.
On other desktops bind `framewarden --toggle`, `--fps-up` and `--fps-down` yourself.

## License

MIT, see [LICENSE](LICENSE).
