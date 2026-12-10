# Prototype RTX Compatibility Mod

[Русский](README.ru.md)

A 32-bit ASI plugin for Prototype (2009) that adapts parts of the game's D3D9 rendering and engine data for RTX Remix. A separate 64-bit `prototype_sky_reader.exe` reads the runtime's sky mode. The plugin, ASI loader, Remix bridge, runtime and game are separate components.

The code includes engine signature scanning, D3D9 hooks, camera and light handling, visibility modes, material and particle routing, and an in-game overlay. Availability and results depend on the game and runtime builds and the configuration; an installed hook does not by itself prove that a feature works in game. `SyncNumos` appears in the example INI but is not implemented in the current sun bridge.

The current source-based documentation is in Russian:

- [Documentation index](docs/INDEX.ru.md)
- [Architecture and lifecycle](docs/ARCHITECTURE.ru.md)
- [Rendering, resources and input](docs/RENDERING.ru.md)
- [Engine hooks and Remix API](docs/ENGINE_RUNTIME.ru.md)
- [Configuration and diagnostics](docs/CONFIGURATION.ru.md)
- [Building and testing](docs/DEVELOPMENT.ru.md)

`build.cmd` builds and stages the plugin and helper; it does not install them into the game. The repository's two INI templates differ, so review the configuration guide before choosing one.

## Credits

- [hopelessnes5](https://github.com/hopelessnes5/) — PBR materials.
- [RTX Remix Plus](https://github.com/RemixProjGroup/dxvk-remix) — extended Remix runtime and API bridge.
- [NVIDIA RTX Remix](https://github.com/NVIDIAGameWorks/rtx-remix) — rendering platform and toolkit.
- [PrototypeFix](https://www.nexusmods.com/prototype/mods/52) by emoose — game fixes and ASI loader.
- [MinHook](https://github.com/TsudaKageyu/minhook) — hooking library.

*Prototype* is a trademark of Activision Publishing, Inc.
