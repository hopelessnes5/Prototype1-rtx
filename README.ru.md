> **Статус документации:** текст v60.1 ниже сохранён как описание прежней сборки и может расходиться с текущим рабочим деревом. Начните с [актуального указателя](docs/INDEX.ru.md). Текущий мост не реализует `SyncNumos`, а два образца INI различаются. Описание по исходникам не гарантирует работу в игре.

<p align="center">
  <img src="docs/media/cover.png" alt="Prototype RTX Compatibility Mod" width="100%">
</p>

<p align="center">
  <a href="README.md">English</a> | <strong>Русский</strong>
</p>

# Prototype RTX Compatibility Mod (v60.1)

Нативный 32-битный слой совместимости на Rust (`prototype_rtx.asi`) и вспомогательный 64-битный сервис (`prototype_sky_reader.exe`) для работы трассировки пути **NVIDIA RTX Remix Plus 2.0+ (Remix API 1.0.0)** в ***Prototype* (2009)** (движок Titanium / Pure3D от Radical Entertainment).

> [!WARNING]
> **Статус ранней тестовой сборки (v60.1):** Это рабочая тестовая версия в активной разработке. Возможны периодические вылеты, недоработки материалов/освещения и визуальные артефакты.

---

## Содержание

1. [Обзор и статус](#обзор-и-статус)
2. [Архитектура и конвейер](#архитектура-и-конвейер)
3. [Настройка Bridge и конфигов](#настройка-bridge-и-конфигов)
4. [Скриншоты](#скриншоты)
5. [Сборка из исходников](#сборка-из-исходников)
6. [Установка (для игроков) и известные проблемы](#установка-для-игроков-и-известные-проблемы)
7. [Благодарности и дисклеймер](#благодарности-и-дисклеймер)

---

## Обзор и статус

*Prototype* (2009) использует 32-битный программируемый конвейер Direct3D 9 с отложенным/аддитивным освещением, двухстримовой геометрией города, агрессивным отсечением по пирамиде видимости и кастомными шейдерными материалами (покраска и стёкла транспорта, светящиеся окна/фасады, вода, мягкие частицы, объёмный дым). В чистом виде DXVK-Remix не может корректно восстановить камеру сцены, 360°-геометрию за спиной игрока, динамические источники света движка и статический батчинг BLAS.

`prototype_rtx.asi` связывает движок Titanium / Pure3D с **RTX Remix Plus 2.0+ (`Remix API 1.0.0`)** через независимые переключатели по категориям (`[RemixApi]`) с сохранением рабочего D3D9-фолбэка:

- **Прямая интеграция Remix API 1.0.0:** источники света движка (`CreateLight` / `DestroyLight` / `DrawLightInstance`), детектор скачков камеры (сброс истории SHaRC / NRC / Smart 360°), синхронизация тумана/атмосферы, игровых параметров `__proto.*` и цветокоррекции по времени суток.
- **Stage 0 `StaticFfpBypass`:** переводит проверенную статичную непрозрачную геометрию города на Fixed-Function Pipeline (`SetVertexShader(NULL)` + `SetPixelShader(NULL)`), выводя DXVK-Remix из тяжёлого пути `useVertexCapture` / покадрового `BLAS refit` в режим `merged BLAS` с сохранением нативных D3D9-хешей текстур (`mat_<HASH>`) для всех USD PBR-модов — с защитой скайдома и бэкдропов.
- **Smart 360° Visibility (`Mode=4`):** сохраняет 100% геометрии в основном фрустуме камеры и выборочно догружает геометрию за спиной по тирам дистанции/размера, с учётом направления солнца (кастеры теней), отражений, света и эмиссивов.
- **Внутриигровое D3D9-меню (`Insert` / `F10`) и горячая перезагрузка (`F9`):** настройка всех подсистем в реальном времени с сохранением в `prototype_rtx.ini`.

---

## Архитектура и конвейер

> Подробные реверс-инженерные заметки по движку Titanium / Pure3D (проверенные RVA `prototypeenginef.dll` для билдов `18E4`/`D331`, раскладка структур `LightingManager` и `pure3d::Light`, хеши шейдеров, особенности проходов D3D9 и открытые задачи для разработчиков) вынесены в **[`docs/ENGINE_NOTES.md`](docs/ENGINE_NOTES.md)**.

Cargo workspace (`Cargo.toml`) собирает два бинарника:

| Крейт | Таргет | Выходной файл | Назначение |
|---|---|---|---|
| `crates/prototype_rtx` | `i686-pc-windows-msvc` (`cdylib`) | `prototype_rtx.asi` | 32-битный внутрипроцессный слой перехвата D3D9, движка, ввода и Remix API 1.0.0 |
| `crates/sky_reader` | `x86_64-pc-windows-msvc` (`+crt-static`) | `prototype_sky_reader.exe` | 64-битный read-only помощник, читающий `RtxOptions::skyMode` из 64-битного сервера Remix Bridge |

### 1. Слой перехватов (`src/lib.rs`, `src/bridge/hooks.rs`, `src/engine/*`)

Плагин загружается через Ultimate ASI Loader (`binkw32.dll` → `binkw32Hooked.dll`). Из `DllMain` запускается фоновый поток `init_hook_thread`, ожидающий загрузки `prototypeenginef.dll` и `d3d9.dll`, инициализирующий **MinHook** (собирается вместе с `crates/prototype_rtx/csrc/seh_guard.c` для MSVC SEH и трамплинов x86 `__fastcall` → `__thiscall`), и ставит перехваты:

- **Перехваты D3D9 / Remix Bridge:**
  - `Direct3DCreate9`, `IDirect3D9::CreateDevice`, `IDirect3DDevice9::Present` (vtable 17), `Reset`, `DrawPrimitive`, `DrawIndexedPrimitive`, `DrawPrimitiveUP`, `DrawIndexedPrimitiveUP`.
  - Lock-free теневое отслеживание RT0 и DepthStencil (убирает ~5 500–6 000 IPC-вызовов `GetRenderTarget` за кадр через 32-битный мост).
  - Троттлинг spin-wait цикла `IDirect3DQuery9::GetData` (`[Performance] ThrottleQueryGetData=1`) — снижает шторм запросов с ~80 000/кадр до `< 100`/кадр.
  - `VertexRangeGuard` (`FixVertexBufferRange`) и маршрутизация материалов (`texture_bridge`, `facade_glow`, `window_glow`, `vehicle_paint`, `vehicle_pbr`, `smoke_bridge`, `particle_*`, `vram_guard`).
- **Перехваты движка `prototypeenginef.dll` по сигнатурам:**
  - При запуске плагин ищет уникальные совпадения в исполняемых секциях PE и проверяет цели относительных вызовов, используемых обработкой видимости. Если сигнатуры для функции плагина не разрешились, эта функция отключается.
  - **Основная камера (`engine/main_camera.rs`):** перехват `ViewSetupRender`, `MainWorldRender` и `SetViewMatrix` для точного захвата матриц основной камеры (`V51-MAIN-VIEW`) с фолбэком восстановления из шейдерных констант.
  - **Видимость и Smart 360° (`engine/visibility.rs`):** перехваты проверки фрустума, occlusion, сферических тестов и создания задач видимости для контролируемой подачи геометрии вокруг камеры ради RT-теней, GI и отражений.
  - **Источники света движка (`engine/lights.rs`):** перехват `LightingManager::CollectFrameLights` через C-трамплин `__fastcall` с SEH-защитой; читает неотсечённые 360° объекты `pure3d::Light` напрямую из памяти движка (мировая позиция, векторы `forward`/`right`, цвет RGB, интенсивность, радиус затухания, внутренний и внешний углы прожектора).
- **Оверлей и блокировка ввода (`overlay/imgui_menu.rs`, `overlay/input_hook.rs`, `overlay/ttf_font.rs`):**
  - Лёгкий D3D9-оверлей с растеризацией шрифта Segoe UI TTF на `Present`.
  - При открытом меню перехватывает DirectInput8 (`GetDeviceState` / `GetDeviceData`), RawInput (`GetRawInputData` для `RIM_TYPEMOUSE`) и Win32-курсор (`SetCursorPos` / `ClipCursor` / `ShowCursor`), исключая рывки камеры и залипание курсора.

### 2. Трансляция через Remix API 1.0.0 (`remix_api_client.rs`, `api_camera.rs`, `api_lights.rs`, `api_atmosphere.rs`)

`remix_api_client.rs` инициализирует `remixapi_InitializeLibrary` на проверенном 32-битном мосте Remix Plus v2.0.0 (`d3d9.dll`, `REMIXAPI_VERSION_1_0_0`, с откатом на legacy-версию) и управляет:

- **Камерой и скачками камеры (`api_camera.rs`):** вызывает `SetupCamera` + `RemixApiCameraInfoFrameEventsEXT` при наличии экспорта и чисто откатывается на D3D9 `SetTransform` + однокадровый импульс `rtx.neuralRadianceCache.resetHistory` на 32-битном мосте. `CameraCutDetector` мгновенно сбрасывает историю SHaRC / NRC / Smart 360° при телепортах (`> 25 м`), резких разворотах (`> 70°`), скачках FOV (`> 12°`) и выходе из меню.
- **Светом движка (`api_lights.rs` + `policy/api_lights_policy.rs`):** преобразует `pure3d::Light` (уличные фонари, фары машин, динамические вспышки и эффекты — point и spot) в сферические/конусные источники `RemixApiLightInfoSphereEXT` (`CreateLight` / `DestroyLight` / `DrawLightInstance`) с приоритезацией по `intensity / dist²` (бюджет `ApiLightsMaxCount=96`), кешированием хендлов (`LightHandleCache`), разделением одиночного луча авто на парные левую/правую фары вдоль `±right` (полуинтервал `0.72 м`), отдельным радиусом задней полусферы (`75 м`) и подавлением ванильных D3D9 аддитивных световых проходов (`ApiLightsSuppressNativePointPass=1`) против двойного освещения.
- **Атмосферой, туманом и цветокоррекцией (`api_atmosphere.rs`):** считывает состояние мирового тумана D3D9 один раз на первом мировом draw call кадра (`observe_world_fog_once`), синхронизирует `rtx.volumetrics.transmittanceColor` (только при `skyMode == 0`, не мешая NUMOS), игровые значения `__proto.*` (`SetGameValue`) и цветокоррекцию (`remixapi_SetColorGrade`) со строгим epsilon dirty-check (`ApiAtmosphereDirtyEpsilon=0.010`), выдавая 0 IPC-вызовов в стабильных кадрах.

### 3. `StaticFfpBypass` и исправление скайбокса (`src/policy/static_ffp_policy.rs`)

Чтобы убрать CPU-ботлнек DXVK-Remix на `useVertexCapture` и ~2 000 покадровых `BLAS refit`, режим `[RemixApi] StaticFfpBypass=1` отключает программируемые шейдеры (`SetVertexShader(NULL)` + `SetPixelShader(NULL)` с настройкой `COLOROP = SELECTARG1(TEXTURE)` на Stage 0, чтобы атрибут `COLOR0` в Stream 1 зданий не искажал альбедо) **только** для строго классифицированной статики:
- индексированные буферы `D3DPOOL_MANAGED`, не менявшиеся через non-readonly `Lock` не менее `30` кадров;
- `POSITION0` (`FLOAT3`/`FLOAT4`), без `POSITIONT` (2D UI), без `BLENDWEIGHT`/`BLENDINDICES` (скиннинг Алекса/NPC/заражённых), без квантованных нормалей;
- непрозрачные вызовы (`ALPHABLENDENABLE == FALSE`) с валидными матрицами `World` + `WVP`;
- **Защита скайбокса и бэкдропов:** отсеиваются шейдеры скайдома/горизонта (`1559FD7C/7213F080`, `8F297D90/780059C2`), не-основные проекции, cubemap/volume-текстуры и небесные состояния глубины (`ZENABLE == FALSE` либо `ZWRITEENABLE == 0` с непрозрачно-несовместимым `ZFUNC`), при этом здания города после `zfill`-препасса (`ZENABLE=TRUE, ZWRITE=0, ZFUNC=EQUAL/LESSEQUAL/LESS`) по-прежнему идут по быстрому FFP-пути.

### 4. Зачем нужен 64-битный `prototype_sky_reader.exe` (`crates/sky_reader/src/main.rs`)

*Prototype* — 32-битный (`x86`) процесс, тогда как сервер RTX Remix Plus (`NvRemixBridge.exe` с 64-битной `.trex/d3d9.dll`) работает в 64-битном адресном пространстве, недоступном напрямую из 32-битного ASI.

- `prototype_rtx.asi` скрыто запускает `prototype_sky_reader.exe` (`CREATE_NO_WINDOW`) и обменивается с ним через Windows Shared Memory (`Local\PrototypeRtxSun_<pid>_<tick>`, 28-байтная структура `SkyReaderState`, magic `0x19535950`, атомарный счётчик последовательности).
- `prototype_sky_reader.exe` использует **исключительно чтение** (`PROCESS_VM_READ` — без инъекций, без удалённой записи и без создания потоков) для чтения `RtxOptions::skyMode` из проверенной по SHA-256 `.trex/d3d9.dll` (поддерживаются Remix Plus v1, v2.0.0 и read-only PE RIP-relative AOB-фолбэк для будущих сборок v2.x).
- Благодаря этому `sun_bridge.rs` и `api_atmosphere.rs` точно знают, включено ли оригинальное небо (`skyMode == 0`) или NUMOS (`skyMode == 1`), и корректно управляют солнцем, фолбэк-светом и туманом без конфликтов с NUMOS.

---

## Настройка Bridge и конфигов

Эталонные конфиги сборки v60.1 лежат в каталоге [`configs/`](configs/):
- [`configs/bridge.conf`](configs/bridge.conf) → `<Папка игры>\.trex\bridge.conf`
- [`configs/prototype_rtx.ini`](configs/prototype_rtx.ini) → `<Папка игры>\prototype_rtx.ini`
- [`configs/rtx.conf`](configs/rtx.conf) → `<Папка игры>\rtx.conf`
- [`configs/user.conf`](configs/user.conf) → `<Папка игры>\user.conf`

### Ключевые параметры `.trex\bridge.conf` (Remix Plus v2)

| Параметр | Значение | Назначение |
|---|---|---|
| `exposeRemixApi` | `True` | Открывает экспорт `remixapi_InitializeLibrary` (Remix API 1.0.0) для `prototype_rtx.asi` |
| `clientChannelMemSize` / `serverChannelMemSize` | `256MB` | Исключает затыки кольцевых буферов общей памяти при пиковой нагрузке города |
| `clientCmdQueueSize` / `serverCmdQueueSize` / `*DataQueueSize` | `524288` | Расширенные очереди команд/данных под плотные городские кадры (до ~10 000 объектов) |
| `useSharedHeap` | `False` | Изоляция куч клиента и сервера для стабильности 32-битного процесса |
| `useShadowMemoryForDynamicBuffers` / `alwaysCopyEntireStaticBuffer` | `True` | Корректная репликация динамических и статических VB/IB через мост 32→64 bit |
| `client.DirectInput.forward.mousePolicy` | `2` | Корректный проброс мыши с поддержкой оверлея и меню Remix |
| `presentSemaphoreEnabled` / `presentSemaphoreMaxFrames` | `True` / `1` | Ровный фреймпейсинг без лишней буферизации кадров |
| `commandBatchingEnabled` | `True` | Батчинг команд для снижения накладных расходов IPC |
| `disableTimeouts` | `True` | Защита от ложных обрывов моста при компиляции шейдеров и долгих загрузках |

### Ключевые секции `prototype_rtx.ini` и горячие клавиши

- **`[Compatibility]`**: маршрутизация материалов и эффектов (`FixWaterMaterial`, `ApproximateVehiclePaint`, `FixVehicleGlass`, `RouteWindowGlow`, `RouteFacadeGlow`, `FixVertexBufferRange`, `CaptureFireVertexColor` и др.).
- **`[Visibility]` и `[Smart360]`**: `Mode=4` (Smart 360°), дистанционные/размерные тиры (`40м / 150м / 350м`), гистерезис (`0.15`), sun-aware тени, сохранение отражений, источников света и эмиссивов, пропуск внеэкранного depth-препасса.
- **`[RemixApi]`**: переключатели подсистем (`ApiCameraEnabled`, `ApiCameraCutEnabled`, `ApiLightsEnabled`, `ApiAtmosphereEnabled`, `StaticFfpBypass=1`), лимиты и масштабы света, разделение фар авто, параметры тумана и цветокоррекции.
- **`[Performance]`**: `ThrottleQueryGetData=1`.
- **`[Particles]`**: дистанция (`95 м`), лимит draw call'ов (`96`) и тумблеры категорий частиц.

| Клавиша | Действие |
|---|---|
| `Insert` или `F10` | Открыть/закрыть внутриигровое меню **Prototype RTX Compatibility** |
| `F9` | Горячая перезагрузка `prototype_rtx.ini` (включая `[RemixApi]`, `[Smart360]`, `[Particles]` и шейдерные правила) |
| `F6` | Переключение режима видимости / куллинга |
| `F8` | Диагностический захват шейдеров/текстур (`CaptureKey=119`) |
| `Alt + X` | Открыть меню **NVIDIA RTX Remix** |

---

## Скриншоты

| Дневной Манхэттен и открытое меню V60 (`Insert`/`F10`) | Ночные витрины и отражения на асфальте |
|---|---|
| ![Дневной кадр и меню ImGui](docs/media/shot_01_daytime_imgui_menu.jpg) | ![Ночные витрины и отражения](docs/media/shot_02_night_storefronts_reflections.jpg) |

| Ночной проспект и светящиеся окна | PBR-материалы транспорта и уличные отражения |
|---|---|
| ![Ночной проспект](docs/media/shot_03_night_avenue_windows.jpg) | ![PBR транспорта и улица](docs/media/shot_04_vehicle_pbr_street.jpg) |

<p align="center">
  <img src="docs/media/shot_05_rooftop_city_panorama.jpg" alt="Ночная панорама Манхэттена с крыши" width="100%">
  <br>
  <em>Ночная панорама Манхэттена с крыши — светящиеся фасады, дымка и трассированные отражения улиц</em>
</p>

---

## Сборка из исходников

### Требования

1. **Rust (`rustup`)** с двумя Windows MSVC-таргетами:
   ```powershell
   rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc
   ```
2. **Visual Studio Build Tools** (разработка классических приложений на C++, тулчейны x86 и x64).
3. **Microsoft DirectX SDK (June 2010)** по пути `C:\Program Files (x86)\Microsoft DirectX SDK (June 2010)` (или через переменную среды `DXSDK_DIR` — нужен `crates/prototype_rtx/build.rs` для линковки `d3dx9.lib`).
4. **Исходники MinHook** в папке `deps/minhook`:
   ```powershell
   git clone https://github.com/TsudaKageyu/minhook.git deps/minhook
   ```
5. *(Опционально, для сборки установщика)* **Inno Setup 6** (`ISCC.exe`).

### Команды сборки и тестирования

Сборка 32-битного плагина (`prototype_rtx.asi`) и 64-битного `prototype_sky_reader.exe` через Cargo:

```powershell
# 1. Сборка 32-битного ASI-плагина (переименовать target\i686-pc-windows-msvc\release\prototype_rtx.dll -> prototype_rtx.asi)
cargo build --locked --release --package prototype_rtx --target i686-pc-windows-msvc

# 2. Сборка 64-битного помощника sky_reader (статический CRT +crt-static из .cargo/config.toml)
cargo build --locked --release --package prototype_sky_reader --target x86_64-pc-windows-msvc

# 3. Прогон юнит-тестов, аппаратных D3D9 device-тестов и тестов sky_reader
cargo test --locked --package prototype_rtx --target i686-pc-windows-msvc --test unit_tests
cargo test --locked --package prototype_rtx --target i686-pc-windows-msvc --test device_tests -- --test-threads=1
cargo test --locked --package prototype_sky_reader --target x86_64-pc-windows-msvc
```

Либо полная сборка + тесты + копирование в `build-x86\` и `build-x64\` одной командой:

```cmd
build.cmd
```

*(Флаг `build.cmd --skip-device-tests` пропускает аппаратные D3D9-тесты на системах без GPU.)*

### Сборка Windows-установщика (Inno Setup 6)

Скрипт установщика расположен в [`installer/prototype_rtx_installer.iss`](installer/prototype_rtx_installer.iss). Он собирает многотомный установщик (`DiskSpanning=yes`, `DiskSliceSize=1800000000`, `lzma2/fast`) без включения бинарников рантайма RTX Remix:

```powershell
# Быстрое UI-превью (без упаковки ассетов)
ISCC.exe /DUI_PREVIEW installer\prototype_rtx_installer.iss

# Чистая публичная / Nexus Mods сборка установщика (Prototype_RTX_v60.1_Nexus_Setup.exe + Setup-1..2.bin)
ISCC.exe /DNEXUS_EDITION installer\prototype_rtx_installer.iss
```

---

## Установка (для игроков) и известные проблемы

**Официальная страница мода на Nexus Mods:** https://www.nexusmods.com/prototype/mods/148

### Обязательные внешние зависимости (устанавливаются отдельно)

Публичный установщик (~2.5 ГБ для скачивания / ~5 ГБ на диске, включает **32 пакета материалов** в `rtx-remix\mods\`) **не** содержит сторонние игровые ассеты, фиксы вылетов и рантаймы RTX Remix. Установите их отдельно до запуска установщика:

1. **Prototype Crash Fix** ([PrototypeFix](https://www.nexusmods.com/prototype/mods/52)) — загрузчик ASI (`binkw32.dll` для `prototype_rtx.asi`) и исправление вылетов на современных ПК.
2. **prototype 2015 Remastered model material textures** — https://www.nexusmods.com/prototype/mods/85
3. **Один из рантаймов RTX Remix на выбор** *(не устанавливать оба одновременно)*:
   - **RTX Remix Plus 2.0+** *(рекомендуемый)* — https://github.com/RemixProjGroup/dxvk-remix/
   - **ИЛИ** альтернативный форк **GTAIV RTX Remix Runtime 1.8.0** *(от xoxor4d)*

### Порядок установки

1. **Установите Prototype Crash Fix** в корневую папку *Prototype* (2009) (и примените патч запуска для Steam при необходимости).
2. **Установите [prototype 2015 Remastered model material textures](https://www.nexusmods.com/prototype/mods/85)** по его инструкции.
3. **Установите ОДИН рантайм RTX Remix:** распакуйте либо **RTX Remix Plus 2.0+** ([RemixProjGroup/dxvk-remix](https://github.com/RemixProjGroup/dxvk-remix/)), либо **GTAIV RTX Remix Runtime 1.8.0** (*от xoxor4d*) в корневую папку игры (рядом с `prototypef.exe` должны появиться `d3d9.dll` и папка `.trex\`).
4. **Скачайте и запустите установщик v60.1:** из раздела [**Releases**](../../releases) (или с [Nexus Mods](https://www.nexusmods.com/prototype/mods/148)) скачайте **все 3 файла** (~2.5 ГБ суммарно) в **одну папку**:
   - `Prototype_RTX_v60.1_Nexus_Setup.exe`
   - `Prototype_RTX_v60.1_Nexus_Setup-1.bin`
   - `Prototype_RTX_v60.1_Nexus_Setup-2.bin`
   Запустите `Prototype_RTX_v60.1_Nexus_Setup.exe` и укажите папку с игрой. Установщик сохранит исходный `.trex\bridge.conf` в `_rtx_mod_backup\` и установит `prototype_rtx.asi`, `prototype_rtx.ini`, `prototype_sky_reader.exe`, настроенные `rtx.conf` / `user.conf`, **32 пакета материалов** в `rtx-remix\mods\` и сохранения (опционально, с бэкапом существующих сохранений в `Документы\Prototype_backup`).
5. **Параметры запуска:** пропишите в свойствах запуска игры (Steam → Свойства → Параметры запуска, или в ярлыке):
   ```text
   NoMovie Windowed
   ```
6. **Чистый откат:** запустите `_rtx_mod_uninstall\unins000.exe` (или удалите через «Установленные приложения» Windows). Деинсталлятор удалит файлы мода и вернёт исходный `.trex\bridge.conf`, не затрагивая оригинальные архивы игры, отдельно установленный мод на текстуры, Prototype Crash Fix, рантайм RTX Remix и резервную копию сохранений (`Документы\Prototype_backup`).

### Известные проблемы (v60.1)

- **Статус тестовой сборки:** при длительных сессиях или быстрых переходах между сценами возможны редкие вылеты GPU/моста.
- **Частицы и материалы:** часть эффектов, альфа-объектов, дальних LOD и водных/отражающих поверхностей ещё дорабатывается.
- **Производительность CPU/Bridge:** для максимального FPS держите включёнными `StaticFfpBypass=1`, `ThrottleQueryGetData=1` и `Mode=4` (Smart 360°).

---

## Благодарности и дисклеймер

- **[hopelessnes5](https://github.com/hopelessnes5/)** — PBR-материалы.
- **[RTX Remix Plus (`RemixProjGroup/dxvk-remix`)](https://github.com/RemixProjGroup/dxvk-remix)** — расширенный рантайм DXVK-Remix и мост Remix API 1.0.0.
- **[NVIDIA RTX Remix](https://github.com/NVIDIAGameWorks/rtx-remix)** — платформа трассировки пути и инструментарий.
- **[PrototypeFix](https://www.nexusmods.com/prototype/mods/52)** (автор *emoose*) — фиксы вылетов, Ultimate ASI Loader (`binkw32.dll`) и патч запуска Steam-версии.
- **[MinHook](https://github.com/TsudaKageyu/minhook)** — библиотека перехватов x86.

**Дисклеймер:** В данном репозитории размещены **только исходный код, скрипты сборки и текстовые конфигурационные файлы**. Никакие защищённые авторским правом ассеты *Prototype* (2009), сторонние бинарники или файлы рантайма RTX Remix в Git-репозиторий не включены. *Prototype* является товарным знаком Activision Publishing, Inc.
