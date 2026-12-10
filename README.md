> **Documentation status:** The v60.1 text below is a historical release description and may differ from the current working tree. Start with the [current documentation index](docs/INDEX.ru.md). The current sun bridge does not implement `SyncNumos`; the two INI samples differ. Source descriptions do not guarantee in-game behavior.

<p align="center">
  <img src="docs/media/cover.png" alt="Prototype RTX Compatibility Mod" width="100%">
</p>

<p align="center">
  <strong>English</strong> | <a href="README.ru.md">Русский</a>
</p>

# Prototype RTX Compatibility Mod (v60.1)

A native 32-bit Rust compatibility layer (`prototype_rtx.asi`) and companion 64-bit helper (`prototype_sky_reader.exe`) enabling **NVIDIA RTX Remix Plus 2.0+ (Remix API 1.0.0)** path tracing in ***Prototype* (2009)** (Radical Entertainment Titanium / Pure3D engine).

> [!WARNING]
> **Early Test Build Status (v60.1):** This release is a working early engineering test build. Expect occasional crashes, shader/material edge cases, and visual artifacts as lighting, alpha-handling, and static batching continue to evolve.

---

## Table of Contents

1. [Overview & Status](#overview--status)
2. [Architecture & Pipeline](#architecture--pipeline)
3. [Bridge & Runtime Configuration](#bridge--runtime-configuration)
4. [Screenshots](#screenshots)
5. [Building from Source](#building-from-source)
6. [Installation (End-Users) & Known Issues](#installation-end-users--known-issues)
7. [Credits & Disclaimer](#credits--disclaimer)

---

## Overview & Status

*Prototype* (2009) renders its world through a 32-bit Direct3D 9 programmable shader pipeline with deferred/additive lighting passes, multi-stream static city meshes, aggressive frustum/occlusion culling, and custom shader-packed materials (vehicle paint/glass, emissive windows/facades, water, soft particles, and volume smoke). Out of the box, standard DXVK-Remix cannot recover the scene camera, unculled 360° world geometry, dynamic engine lights, or native static BLAS batching.

`prototype_rtx.asi` bridges the Titanium / Pure3D engine to **RTX Remix Plus 2.0+ (`Remix API 1.0.0`)** with independent per-category switches (`[RemixApi]`) and clean D3D9 fallbacks:

- **Direct Remix API 1.0.0 integration:** engine lights (`CreateLight` / `DestroyLight` / `DrawLightInstance`), camera cut discontinuity detection (flushing SHaRC / NRC / Smart 360° history), fog/atmosphere transmittance, `__proto.*` game values, and time-of-day color grading.
- **Stage 0 `StaticFfpBypass`:** switches verified static opaque city geometry to Fixed-Function Pipeline (`SetVertexShader(NULL)` + `SetPixelShader(NULL)`) so DXVK-Remix exits per-frame `useVertexCapture` / `BLAS refit` and enables static merged BLAS while preserving native D3D9 `mat_<HASH>` texture hashes for USD PBR mods — with explicit skydome/backdrop protection.
- **Smart 360° Visibility (`Mode=4`):** keeps 100% of the primary camera frustum while selectively submitting behind-camera geometry by distance/size tiers, sun-aware shadow casters, reflections, lights, and emissives.
- **In-game D3D9 overlay (`Insert` / `F10`) & hot-reload (`F9`):** live runtime tuning for Remix API, Smart 360°, particles, and INI serialization without restarting the game.

---

## Architecture & Pipeline

> For low-level reverse-engineering details (verified `prototypeenginef.dll` RVAs for `18E4`/`D331`, `LightingManager` & `pure3d::Light` memory layouts, shader hashes, D3D9 render pass quirks, and open contributor targets), see **[`docs/ENGINE_NOTES.md`](docs/ENGINE_NOTES.md)**.

The Cargo workspace (`Cargo.toml`) builds two binaries:

| Crate | Target | Output | Role |
|---|---|---|---|
| `crates/prototype_rtx` | `i686-pc-windows-msvc` (`cdylib`) | `prototype_rtx.asi` | 32-bit in-process D3D9, engine, input, and Remix API 1.0.0 compatibility layer |
| `crates/sky_reader` | `x86_64-pc-windows-msvc` (`+crt-static`) | `prototype_sky_reader.exe` | 64-bit read-only helper reading `RtxOptions::skyMode` from Remix's 64-bit bridge server |

### 1. Hook Layer (`src/lib.rs`, `src/bridge/hooks.rs`, `src/engine/*`)

Loaded via Ultimate ASI Loader (`binkw32.dll` -> `binkw32Hooked.dll`), `DllMain` starts a background initialization thread (`init_hook_thread`) that waits for `prototypeenginef.dll` and `d3d9.dll`, initializes **MinHook** (compiled together with `crates/prototype_rtx/csrc/seh_guard.c` for MSVC SEH & x86 `__fastcall` -> `__thiscall` trampolines), and installs:

- **D3D9 / Remix Bridge Hooks:**
  - `Direct3DCreate9`, `IDirect3D9::CreateDevice`, `IDirect3DDevice9::Present` (vtable slot 17), `Reset`, `DrawPrimitive`, `DrawIndexedPrimitive`, `DrawPrimitiveUP`, `DrawIndexedPrimitiveUP`.
  - Lock-free RT0 / DepthStencil shadow state tracking (avoiding ~5,500–6,000/frame `GetRenderTarget` IPC calls over the 32-bit Remix bridge).
  - `IDirect3DQuery9::GetData` spin-wait throttling (`[Performance] ThrottleQueryGetData=1`), cutting query spam from ~80,000/frame to `< 100`/frame.
  - `VertexRangeGuard` (`FixVertexBufferRange`) and material routing (`texture_bridge`, `facade_glow`, `window_glow`, `vehicle_paint`, `vehicle_pbr`, `smoke_bridge`, `particle_*`, `vram_guard`).
- **Signature-based engine hooks (`prototypeenginef.dll`):**
  - The plugin resolves unique byte patterns in executable PE sections at startup and checks the destinations of the relative calls used by visibility. A feature with unresolved signatures stays disabled.
  - **Main Camera (`engine/main_camera.rs`):** intercepts `ViewSetupRender`, `MainWorldRender`, and `SetViewMatrix` to capture verified main-scene matrices (`V51-MAIN-VIEW`), with per-draw shader constant recovery fallback.
  - **Visibility & Smart 360° (`engine/visibility.rs`):** hooks frustum visibility, occlusion testing, sphere tests, and visibility task creation to supply bounded 360° behind-camera geometry for ray-traced shadows, GI, and reflections.
  - **Engine Lights (`engine/lights.rs`):** hooks `LightingManager::CollectFrameLights` via C `__fastcall` SEH trampoline to extract unculled 360° `pure3d::Light` entries directly from engine memory (world position, forward/right vectors, RGB color, intensity, attenuation range, inner/outer spot cone angles).
- **Overlay & Input Blocker (`overlay/imgui_menu.rs`, `overlay/input_hook.rs`, `overlay/ttf_font.rs`):**
  - Renders a lightweight D3D9 overlay with Segoe UI TTF glyph rasterization on `Present`.
  - While open, intercepts DirectInput8 (`GetDeviceState` / `GetDeviceData`), RawInput (`GetRawInputData` for `RIM_TYPEMOUSE`), and Win32 cursor calls (`SetCursorPos` / `ClipCursor` / `ShowCursor`) to prevent camera spin or cursor trapping.

### 2. Remix API 1.0.0 Translation (`src/bridge/remix_api_client.rs`, `api_camera.rs`, `api_lights.rs`, `api_atmosphere.rs`)

`remix_api_client.rs` binds `remixapi_InitializeLibrary` against verified Remix Plus v2.0.0 `d3d9.dll` (`REMIXAPI_VERSION_1_0_0`, with legacy fallback) and coordinates:

- **Camera & Camera Cuts (`api_camera.rs`):** submits `SetupCamera` + `RemixApiCameraInfoFrameEventsEXT` when exported, and cleanly falls back to verified D3D9 `SetTransform` + one-shot `rtx.neuralRadianceCache.resetHistory` pulses on the 32-bit bridge. `CameraCutDetector` triggers instant SHaRC / NRC / Smart 360° resets on teleports (`> 25 m`), sharp turns (`> 70°`), FOV jumps (`> 12°`), or menu exits.
- **Direct Engine Lights (`api_lights.rs` + `policy/api_lights_policy.rs`):** converts unculled `pure3d::Light` point & spot lights (streetlamps, vehicle headlights, dynamic explosions/effects) into Remix `RemixApiLightInfoSphereEXT` handles via `CreateLight` / `DestroyLight` / `DrawLightInstance`, prioritized by `intensity / dist²` (capped at `ApiLightsMaxCount=96`), with persistent handle caching (`LightHandleCache`), paired vehicle headlight splitting along `±right` (`0.72 m` half-spacing), rear-hemisphere budgeting (`75 m`), and optional suppression of native D3D9 additive light passes (`ApiLightsSuppressNativePointPass=1`) to eliminate double lighting.
- **Atmosphere, Fog & Color Grade (`api_atmosphere.rs`):** captures D3D9 world fog render states once on the first world draw per frame (`observe_world_fog_once`) and syncs `rtx.volumetrics.transmittanceColor` (only when `skyMode == 0` so NUMOS atmospheric sky stays untouched), `__proto.*` game values (`SetGameValue`), and time-of-day color grading (`remixapi_SetColorGrade`), gated by strict epsilon dirty-checking (`ApiAtmosphereDirtyEpsilon=0.010`) so steady frames emit zero IPC traffic.

### 3. `StaticFfpBypass` & Skybox Protection (`src/policy/static_ffp_policy.rs`)

To break the CPU bottleneck caused by DXVK-Remix running `useVertexCapture` and per-frame `BLAS refit` on ~2,000+ static city meshes, `[RemixApi] StaticFfpBypass=1` selectively strips programmable shaders (`SetVertexShader(NULL)` + `SetPixelShader(NULL)`, setting Stage 0 `COLOROP = SELECTARG1(TEXTURE)` so Stream 1 `UBYTE4N COLOR0` attributes on buildings do not tint albedo) **only** when a draw passes strict static classification:
- Indexed `D3DPOOL_MANAGED` buffers untouched by non-readonly `Lock` for `>= 30` frames;
- `POSITION0` (`FLOAT3`/`FLOAT4`), no `POSITIONT` (2D UI), no `BLENDWEIGHT`/`BLENDINDICES` (skeletal skinning for Alex/NPCs/Infected), no quantized normals requiring VS unpack;
- Opaque (`ALPHABLENDENABLE == FALSE`) with valid `World` + `WVP` matrices;
- **Skybox & Backdrop Exclusion:** rejects known skydome/horizon shaders (`1559FD7C/7213F080`, `8F297D90/780059C2`), non-scene camera projections, cubemap/volume textures, and sky-like depth states (`ZENABLE == FALSE`, or `ZWRITEENABLE == 0` paired with non-opaque `ZFUNC`) while still allowing Prototype's `zfill`-prepassed opaque city walls (`ZENABLE=TRUE, ZWRITE=0, ZFUNC=EQUAL/LESSEQUAL/LESS`) to stay on the fast FFP path.

### 4. Why 64-bit `prototype_sky_reader.exe` Exists (`crates/sky_reader/src/main.rs`)

*Prototype* is a 32-bit (`x86`) executable, whereas RTX Remix Plus runs its renderer inside a 64-bit bridge server process (`NvRemixBridge.exe` hosting 64-bit `.trex/d3d9.dll`). A 32-bit DLL cannot inspect 64-bit virtual address space directly.

- `prototype_rtx.asi` spawns `prototype_sky_reader.exe` hidden (`CREATE_NO_WINDOW`) and opens a 28-byte Windows shared memory mapping (`Local\PrototypeRtxSun_<pid>_<tick>`, struct `SkyReaderState`, magic `0x19535950`, atomic sequence counter).
- `prototype_sky_reader.exe` uses **strictly read-only** `PROCESS_VM_READ` access (no DLL injection, no remote writes, no remote threads) to read `RtxOptions::skyMode` from SHA-256-verified `.trex/d3d9.dll` (supporting Remix Plus v1, v2.0.0, and a read-only PE RIP-relative AOB fallback for future v2.x builds).
- This allows `sun_bridge.rs` and `api_atmosphere.rs` to distinguish Original Sky (`skyMode == 0`) from NUMOS Sky (`skyMode == 1`) in real time and sync sun direction/radiance without conflicting with NUMOS.

---

## Bridge & Runtime Configuration

Reference configurations for v60.1 are stored in [`configs/`](configs/):
- [`configs/bridge.conf`](configs/bridge.conf) -> `<GameDir>\.trex\bridge.conf`
- [`configs/prototype_rtx.ini`](configs/prototype_rtx.ini) -> `<GameDir>\prototype_rtx.ini`
- [`configs/rtx.conf`](configs/rtx.conf) -> `<GameDir>\rtx.conf`
- [`configs/user.conf`](configs/user.conf) -> `<GameDir>\user.conf`

### Key `.trex\bridge.conf` Settings (Remix Plus v2)

| Parameter | Value | Purpose |
|---|---|---|
| `exposeRemixApi` | `True` | Exposes `remixapi_InitializeLibrary` (Remix API 1.0.0) to `prototype_rtx.asi` |
| `clientChannelMemSize` / `serverChannelMemSize` | `256MB` | Prevents shared-memory ring buffer stalls under heavy Manhattan draw/texture bursts |
| `clientCmdQueueSize` / `serverCmdQueueSize` / `*DataQueueSize` | `524288` | Accommodates dense urban scenes (~10,000+ submitted objects/commands) without queue backpressure |
| `useSharedHeap` | `False` | Isolates client/server heap allocations for stability on large 32-bit scenes |
| `useShadowMemoryForDynamicBuffers` / `alwaysCopyEntireStaticBuffer` | `True` | Guarantees coherent dynamic/static vertex & index buffer replication across the 32->64-bit bridge |
| `client.DirectInput.forward.mousePolicy` | `2` | Clean mouse forwarding compatible with the in-game overlay and Remix UI |
| `presentSemaphoreEnabled` / `presentSemaphoreMaxFrames` | `True` / `1` | Keeps frame pacing tight with minimal input latency |
| `commandBatchingEnabled` | `True` | Reduces cross-process IPC round-trips |
| `disableTimeouts` | `True` | Prevents spurious bridge disconnect timeouts during shader/pipeline compilation or loading screens |

### Key `prototype_rtx.ini` Sections & In-Game Hotkeys

- **`[Compatibility]`**: material/effect routing (`FixWaterMaterial`, `ApproximateVehiclePaint`, `FixVehicleGlass`, `RouteWindowGlow`, `RouteFacadeGlow`, `FixVertexBufferRange`, `CaptureFireVertexColor`, etc.).
- **`[Visibility]` & `[Smart360]`**: `Mode=4` (Smart 360°), distance/size culling tiers (`40m / 150m / 350m`), hysteresis (`0.15`), sun-aware shadow casters, reflection/light/emissive preservation, and offscreen depth skip.
- **`[RemixApi]`**: independent toggles (`ApiCameraEnabled`, `ApiCameraCutEnabled`, `ApiLightsEnabled`, `ApiAtmosphereEnabled`, `StaticFfpBypass=1`), light budgets/scales, vehicle headlight splitting, fog/color-grade strengths.
- **`[Performance]`**: `ThrottleQueryGetData=1`.
- **`[Particles]`**: distance (`95m`) and per-frame draw budget (`96`) plus category toggles.

| Hotkey | Action |
|---|---|
| `Insert` or `F10` | Toggle **Prototype RTX Compatibility** in-game ImGui overlay menu |
| `F9` | Hot-reload `prototype_rtx.ini` (all `[RemixApi]`, `[Smart360]`, `[Particles]`, and shader rules) |
| `F6` | Cycle visibility / culling mode |
| `F8` | Trigger diagnostic shader/texture capture (`CaptureKey=119`) |
| `Alt + X` | Open **NVIDIA RTX Remix** developer menu |

---

## Screenshots

| Daytime Manhattan & In-Game V60 Overlay (`Insert`/`F10`) | Night Storefronts & Specular Road Reflections |
|---|---|
| ![Daytime & ImGui Menu](docs/media/shot_01_daytime_imgui_menu.jpg) | ![Night Storefronts](docs/media/shot_02_night_storefronts_reflections.jpg) |

| Night Avenue & Emissive Skyscrapers | Vehicle PBR Paint, Glass & Street Reflections |
|---|---|
| ![Night Avenue](docs/media/shot_03_night_avenue_windows.jpg) | ![Vehicle PBR Street](docs/media/shot_04_vehicle_pbr_street.jpg) |

<p align="center">
  <img src="docs/media/shot_05_rooftop_city_panorama.jpg" alt="Manhattan Rooftop Night Panorama" width="100%">
  <br>
  <em>Rooftop Manhattan night panorama — emissive facades, atmospheric haze, and ray-traced street reflections</em>
</p>

---

## Building from Source

### Prerequisites

1. **Rust (`rustup`)** with both Windows MSVC targets:
   ```powershell
   rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc
   ```
2. **Visual Studio Build Tools** (Desktop development with C++, x86 and x64 MSVC toolsets).
3. **Microsoft DirectX SDK (June 2010)** installed at `C:\Program Files (x86)\Microsoft DirectX SDK (June 2010)` (or pointed to by the `DXSDK_DIR` environment variable — required by `crates/prototype_rtx/build.rs` for `d3dx9.lib`).
4. **MinHook sources** placed at `deps/minhook`:
   ```powershell
   git clone https://github.com/TsudaKageyu/minhook.git deps/minhook
   ```
5. *(Optional, for packaging the Windows installer)* **Inno Setup 6** (`ISCC.exe`).

### Build & Test Commands

Build the 32-bit plugin (`prototype_rtx.asi`) and 64-bit helper (`prototype_sky_reader.exe`) via Cargo:

```powershell
# 1. Build 32-bit ASI plugin (rename output target\i686-pc-windows-msvc\release\prototype_rtx.dll -> prototype_rtx.asi)
cargo build --locked --release --package prototype_rtx --target i686-pc-windows-msvc

# 2. Build 64-bit read-only sky_reader helper (uses +crt-static from .cargo/config.toml)
cargo build --locked --release --package prototype_sky_reader --target x86_64-pc-windows-msvc

# 3. Run unit tests, hardware D3D9 device tests, and sky_reader tests
cargo test --locked --package prototype_rtx --target i686-pc-windows-msvc --test unit_tests
cargo test --locked --package prototype_rtx --target i686-pc-windows-msvc --test device_tests -- --test-threads=1
cargo test --locked --package prototype_sky_reader --target x86_64-pc-windows-msvc
```

Or run the full build + test + staging pipeline (`build-x86\prototype_rtx.asi`, `build-x64\prototype_sky_reader.exe`) in one command:

```cmd
build.cmd
```

*(Pass `build.cmd --skip-device-tests` on headless systems without a D3D9 GPU.)*

### Building the Windows Installer (Inno Setup 6)

The installer script lives at [`installer/prototype_rtx_installer.iss`](installer/prototype_rtx_installer.iss). It produces a multi-volume (`DiskSpanning=yes`, `DiskSliceSize=1800000000`, `lzma2/fast`) Windows setup package excluding the RTX Remix runtime binaries:

```powershell
# Fast UI preview build (no asset packing)
ISCC.exe /DUI_PREVIEW installer\prototype_rtx_installer.iss

# Clean public / Nexus Mods release installer (Prototype_RTX_v60.1_Nexus_Setup.exe + Setup-1..2.bin)
ISCC.exe /DNEXUS_EDITION installer\prototype_rtx_installer.iss
```

---

## Installation (End-Users) & Known Issues

**Official Nexus Mods page:** https://www.nexusmods.com/prototype/mods/148

### Required External Dependencies (Install Separately)

The public release installer (~2.5 GB download / ~5 GB on disk, including **32 material packages** in `rtx-remix\mods\`) does **not** bundle third-party game assets, crash fixes, or RTX Remix runtimes. Install these separately first:

1. **Prototype Crash Fix** ([PrototypeFix](https://www.nexusmods.com/prototype/mods/52)) — provides the ASI loader (`binkw32.dll` for `prototype_rtx.asi`) and modern CPU crash fixes.
2. **prototype 2015 Remastered model material textures** — https://www.nexusmods.com/prototype/mods/85
3. **One RTX Remix runtime of your choice** *(do **not** install both simultaneously)*:
   - **RTX Remix Plus 2.0+** *(recommended)* — https://github.com/RemixProjGroup/dxvk-remix/
   - **OR** alternative fork **GTAIV RTX Remix Runtime 1.8.0** *(by xoxor4d)*

### Step-by-Step Installation

1. **Install Prototype Crash Fix** into your *Prototype* (2009) root folder (and apply its Steam launch fix if needed).
2. **Install [prototype 2015 Remastered model material textures](https://www.nexusmods.com/prototype/mods/85)** following its instructions.
3. **Install ONE RTX Remix runtime:** Extract either **RTX Remix Plus 2.0+** ([RemixProjGroup/dxvk-remix](https://github.com/RemixProjGroup/dxvk-remix/)) **or** **GTAIV RTX Remix Runtime 1.8.0** (*by xoxor4d*) into your *Prototype* game root folder (so `d3d9.dll` and `.trex\` are present next to `prototypef.exe`).
4. **Download & run the v60.1 installer:** From this repository's [**Releases**](../../releases) (or [Nexus Mods](https://www.nexusmods.com/prototype/mods/148)), download **all 3 files** (~2.5 GB total) into the **same folder**:
   - `Prototype_RTX_v60.1_Nexus_Setup.exe`
   - `Prototype_RTX_v60.1_Nexus_Setup-1.bin`
   - `Prototype_RTX_v60.1_Nexus_Setup-2.bin`
   Run `Prototype_RTX_v60.1_Nexus_Setup.exe` and point it to your *Prototype* folder. Setup backs up the default `.trex\bridge.conf` into `_rtx_mod_backup\` and installs `prototype_rtx.asi`, `prototype_rtx.ini`, `prototype_sky_reader.exe`, tuned `rtx.conf` / `user.conf`, **32 material packs** in `rtx-remix\mods\`, and optional saves (`Documents\Prototype`, backing up existing saves to `Documents\Prototype_backup`).
5. **Launch Options:** Add the following launch parameters (Steam → Properties → Launch Options, or shortcut target):
   ```text
   NoMovie Windowed
   ```
6. **Clean Uninstall:** Run `_rtx_mod_uninstall\unins000.exe` (or uninstall via Windows *Installed Apps*). It removes mod files and restores the original `.trex\bridge.conf` without touching original game archives, separately installed texture mods, Prototype Crash Fix, the RTX Remix runtime, or backed-up saves (`Documents\Prototype_backup`).

### Known Issues (v60.1)

- **Test-build stability:** Long play sessions or rapid scene transitions may still trigger occasional GPU/bridge crashes on certain scenes.
- **Shader & material edge cases:** Some particles, alpha-blended props, distant LOD transitions, and water/reflection surfaces remain work in progress.
- **CPU / Bridge overhead:** Keep `StaticFfpBypass=1`, `ThrottleQueryGetData=1`, and `Mode=4` (Smart 360°) enabled for optimal framerate.

---

## Credits & Disclaimer

- **[hopelessnes5](https://github.com/hopelessnes5/)** — PBR materials.
- **[RTX Remix Plus (`RemixProjGroup/dxvk-remix`)](https://github.com/RemixProjGroup/dxvk-remix)** — extended DXVK-Remix runtime & Remix API 1.0.0 bridge.
- **[NVIDIA RTX Remix](https://github.com/NVIDIAGameWorks/rtx-remix)** — path-tracing runtime and toolkit.
- **[PrototypeFix](https://www.nexusmods.com/prototype/mods/52)** (by *emoose*) — crash fixes, Ultimate ASI Loader (`binkw32.dll`), and Steam launch fix.
- **[MinHook](https://github.com/TsudaKageyu/minhook)** — x86 hooking library.

**Disclaimer:** This repository contains **source code, build scripts, and text configuration files only**. No copyrighted *Prototype* (2009) game assets, third-party binaries, or RTX Remix runtime binaries are distributed in this Git repository. *Prototype* is a trademark of Activision Publishing, Inc.
