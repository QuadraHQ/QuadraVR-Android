# quadrahq-vr

Quadra's Android runtime runs Roblox's x86_64 Android client in a Linux
window. The goal is to use it for Quadra's VR mode through OpenXR with
WiVRn, SteamVR, or ALVR. Headset output is still in development.

It is written from scratch. Other Android-on-Linux projects are used only as
black boxes to compare behaviour against, never as source.

## Quick start

Use x86_64 Linux with Vulkan drivers and a Wayland or X11 session. To build
from this checkout, install Rust nightly, a C compiler, CMake, pkg-config,
and the SDL3 development package (`SDL3-devel` on Void Linux or
`libsdl3-dev` on Debian).

```sh
cargo +nightly install --locked --path .
quadrahq-vr
```

You can also start the terminal launcher from the checkout with
`cargo +nightly run --locked`. Select **Launch** to start Roblox. The launcher
stays open with logs, CPU usage across threads, and resident memory. **Settings**
saves the display mode and frame rate for the next launch. It also controls
launcher transparency.

Open **Overlay** in the sidebar to choose which stats appear in the headset.
You can show fps, average and p99 frame time, process CPU and RAM, GPU load,
VRAM, GPU temperature, headset refresh, and per-eye resolution. The fps and
frame time graphs can show the last 10, 30, or 60 seconds. P99 frame time
summarizes the last five seconds of frame intervals.

GPU stats use NVIDIA NVML or AMD's driver counters when available. Intel i915,
Intel Xe, and other drivers that expose Linux DRM client counters can show
process GPU load and estimated resident process VRAM. GPU temperature requires
a driver sensor. Integrated GPUs that only use shared system memory have no
dedicated VRAM reading.

Overlay settings apply while VR is running. Look down to fade in the pinned
panel, or use **visibility** to keep it in view. You can also adjust the look
angle, horizontal position, size, background transparency, and Quadra logo.

**Reinstall** replaces the managed APK payload after verification. **Clear Data**
removes local Roblox app data after confirmation.

Use `quadrahq-vr run` for direct launch from a script or another launcher. Use
`quadrahq-vr tui` to open the terminal launcher explicitly.

The first launch downloads about 153 MiB of APKs for Roblox Android 2.748.1527,
checks their SHA-256 hashes, and installs the x86_64 libraries and assets.
Later launches reuse the installation under `$XDG_DATA_HOME/quadrahq-vr/payloads`,
or `~/.local/share/quadrahq-vr/payloads` when `XDG_DATA_HOME` is unset.

Quadra reuses an existing Quadra sign-in when available. Open an experience
and click **Play**. To switch experiences, use Roblox's **Leave** option to
return to the app. Game audio is still in development.

## Updates

Tagged releases are built by GitHub Actions and published on the
[Releases page](https://github.com/QuadraHQ/QuadraVR-Android/releases) with a
SHA-256 checksum. On every launch Quadra VR checks for a newer release, and if
there is one it downloads it, verifies the checksum, replaces itself and
restarts. A failed check never stops the launch. Set `QUADRAHQ_VR_NO_UPDATE=1`
to skip the check, or run `quadrahq-vr update --check` or `quadrahq-vr update`
yourself.

To publish a release, bump `version` in `Cargo.toml`, then push a matching tag
such as `v0.2.0`.

## Troubleshooting

- If the first download fails, check the connection and launch again. An
  incomplete download is discarded. If the installed payload is incomplete,
  the next launch replaces it after verifying a fresh download.
- Runtime logs are in `$XDG_STATE_HOME/quadrahq-vr/logs/latest.log`, or
  `~/.local/state/quadrahq-vr/logs/latest.log`. Set
  `QUADRAHQ_VR_ROBLOX_LOGS=1` to enable Roblox's engine log channels. Those logs
  are under `$XDG_DATA_HOME/quadrahq-vr/files/appData/logs/`, or under
  `~/.local/share/quadrahq-vr/files/appData/logs/`.
- When testing a join, look for `submitted the game launch` and check that
  the experience renders and responds to input. Run
  `cargo +nightly test --locked` to check the runtime from the checkout.

## Stages

| Stage | Goal | Done when |
|---|---|---|
| 0 | Scaffold, APK fetch/unpack, import-surface inspection | The bionic/NDK surface is known (`docs/surface/`) |
| 1 | Android ELF loader and bionic libc/libm/libdl/liblog shims | `JNI_OnLoad` in `libroblox.so` returns |
| 2 | Minimal JNI VM and the Java classes Roblox calls back into | The engine initialises and logs |
| 3 | Window, input, Vulkan through `VK_KHR_android_surface` | The Roblox app renders flat |
| 4 | Audio, sign-in (Quadra's saved cookie), joining games | A game is playable flat |
| 5 | OpenXR output and controller input | Playable in a headset |
| 6 | Quadra launcher integration | Shipped behind Quadra's VR switch |

## Progress

- Stage 0: done.
- Stage 1: done. `JNI_OnLoad` returns JNI 1.6.
- Stage 2: done. Client settings apply, the task scheduler and engine start, and the data model is created.
- Stage 3: the Roblox app renders in a window on Wayland and X11 through Vulkan. Mouse, keyboard, and text input are forwarded.
- Stage 4: saved sign-in and the JNI game handoff are implemented. Audio support is still in development.
- Stage 5: Roblox VR runs in the headset through OpenXR (tested with WiVRn and a Quest 2): head tracking, both eyes, controllers, buttons, hand haptics, and a desktop mirror of the left eye. `--flat` starts without VR; `QUADRAHQ_VR_EMULATE=1` runs the VR device without a headset.

## Tools

```sh
quadrahq-vr --help
quadrahq-vr --version
quadrahq-vr run /path/to/libroblox.so
quadrahq-vr inspect /path/to/libroblox.so
quadrahq-vr splash
```

The explicit library path uses an existing payload with an `assets/`
directory beside `libroblox.so`. The window uses Wayland when
`WAYLAND_DISPLAY` is set and X11 otherwise.

`QUADRAHQ_VR_NO_SPLASH=1` prints plain status lines.
`QUADRAHQ_VR_TRACE_JNI=1` traces Java calls, and `QUADRAHQ_VR_GDB=1` stops
with `SIGTRAP` immediately after mapping `libroblox.so`.

## License

MIT, like Quadra.
