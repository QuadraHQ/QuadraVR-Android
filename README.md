# quadrahq-vr

Quadra's own Android runtime, written in Rust, for playing Roblox's x86_64
Android client in VR on Linux through OpenXR (WiVRn, SteamVR, ALVR). Quadra's
launcher starts it when VR is on; desktop play stays on the macOS client.

It is written from scratch. Other Android-on-Linux projects are used only as
black boxes to compare behaviour against, never as source.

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
- Stage 3: the Roblox app renders in a window on Wayland and X11 through Vulkan. Mouse and keyboard events are forwarded; text entry is not wired yet.

## Tools

```sh
cargo run -- run path/to/libroblox.so
cargo run -- inspect path/to/libroblox.so
cargo run -- splash
```

The window opens on Wayland when `WAYLAND_DISPLAY` is set and on X11 otherwise; Roblox's Android Vulkan surface is mapped onto whichever one is in use.

`QUADRAHQ_VR_NO_SPLASH=1` prints plain status lines, `QUADRAHQ_VR_ROBLOX_LOGS=1` turns on Roblox's SingleSurfaceApp, AppBridge, SurfaceController and Graphics log channels (written to `~/.local/share/quadrahq-vr/appData/logs/`), `QUADRAHQ_VR_TRACE_JNI=1` logs every Java call Roblox makes, and `QUADRAHQ_VR_GDB=1` stops with `SIGTRAP` right after `libroblox.so` is mapped so breakpoints can be placed in it.

lists every symbol the library imports, grouped by bionic symbol version, and
its JNI entry points.

## License

MIT, like Quadra.
