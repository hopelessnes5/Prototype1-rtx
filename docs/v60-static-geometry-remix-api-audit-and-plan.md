> Историческое исследование и план для конкретных версий runtime; предложения не означают реализации в текущем коде. См. [индекс](INDEX.ru.md).

# Prototype RTX Compatibility — V60 Аудит статики, BLAS Refit и план перехода на гибридный Remix API (`CreateMesh` + `DrawInstance`)

> **Дата аудита:** 2026-11-28  
> **Проект:** `E:\prototype-rtx` (текущая развёрнутая версия: **V59**)  
> **Тестовая установка:** `E:\Prototype (2009)\Prototype`  
> **Целевой рантайм:** Remix Plus v2.0.0 (`RemixProjGroup/dxvk-remix`, Remix API `1.0.0`, 32-bit bridge `d3d9.dll` SHA-256 `DE1A57DC85B4546177F41FECE3A0A248B935CC26F0E31CDCD20FA1853815B4EC`)  
> **Поддерживаемые версии движка (`prototypeenginef.dll`):**  
> - `18E4219525509CCB2E5F0D81D4BCA2CC41C113F9D261CC6DCC8937CE2E56A84B`  
> - `D331BE205BDDE99897952EE88261AB7E63C5C65E36A4660E2A367886A3537071`

---

## 0. Краткая сводка проблемы (по свежим логам V59 в городе)

При тестировании в центре Манхэттена (`17:30–17:33`) FPS падает до **12.7–15.0 FPS** (`65–80 ms/кадр`) из-за жёсткого **CPU-ботлнека** на потоке рендера / CS-потоках Remix и на 32→64 мосте, при том что GPU недогружен (**68–78% GPU busy**):

| Источник / Метрика | Значение в городе (V59) | Вклад / Следствие |
|---|---:|---|
| `remix-dxvk.log` `[Perf]` `render thread CPU` | **65.6–74.3 ms/кадр** | Главный ограничитель кадра (`CS threads executing 66.3–78.5 ms`) |
| `remix-dxvk.log` `[Perf]` `GPU busy` | **68–78%** (`50.8–60.6 ms`) | GPU простаивает в ожидании CPU |
| `remix-dxvk.log` `[Perf]` `BLAS built / refit` | **37–100 built / 1813–2171 refit / кадр** | Огромные расходы на обновление BVH каждый кадр |
| `remix-dxvk.log` `[AccelMem]` `merged` | **`0 buckets, 0 instances, 0 prims`** | Статика города **вообще не объединяется** в static merged BLAS |
| `remix-dxvk.log` `[AccelMem]` `BlasEntries` | **3025 entries (`3001 double-buffered`)** | Почти вся геометрия хранится как динамическая с историей вершин |
| `remix-dxvk.log` `[SceneRetained]` | **`2645 direct: not on the preserve path 2594, not static 2564`** | **~97%** инстансов считаются нестатическими |
| `bridge64.log` `[PerfBridge]` `DrawIndexedPrimitive` | **4043–4524 / кадр** (`17.9–20.0 ms` на сервере) | Тяжёлый поток D3D9 draw calls через IPC |
| `bridge64.log` `[PerfBridge]` `StatePacket` + `setters` | **4283–4759 пакетов / 60k–69k setters** (`5.4–5.9 ms`) | `SetSamplerState=22.8k`, `SetTransform=13.7k`, `SetTexture=9.9k` |
| `bridge64.log` `[PerfBridge]` `VertexBuffer9_Unlock` | **183–223 / кадр** (`~0.4–0.6 ms`) | **Доказательство:** ~95% VB города **статичны** и не переписываются |
| `prototype_rtx.log` `[V42-PERF-CPU]` (клиентский CPU мода) | **~14–16 ms / кадр** | `material 4.1 + submitAndWait 3.1 + restore 2.7 + camera 2.4 + classify 1.2` |

> Для справки: исправления V59 по другим узким местам подтверждены этими же логами — `Query9_GetData` упал с ~80 000/кадр до **0.2–1.0/кадр** (`[V59-QUERY-THROTTLE]`), утечка `app textures` (~5.95 GiB) устранена (`[V59-VRAM] total=141.3 MiB`), `CollectFrameLights` стабильно читает `engineRaw=102..124` огней движка без SEH-сбоев, а `V57-VERTEX-RANGE` держит ~50% `cacheHits`. Оставшееся узкое место — **исключительно пайплайн подачи геометрии**.

---

## 1. Аудит текущей архитектуры

### 1.1 Как сейчас перехватывается геометрия
Вся геометрия в V59 перехватывается **строго через D3D9-хуки**; прямых хуков на меши движка Titanium пока нет:

1. **Перехват draw calls и целей рендера** (`crates/prototype_rtx/src/bridge/hooks.rs`):
   - `DrawIndexedPrimitive`, `DrawPrimitive`, `DrawPrimitiveUP`, `DrawIndexedPrimitiveUP`;
   - `SetRenderTarget` (slot 37), `SetDepthStencilSurface` (slot 39), `EndScene`, `Clear`, `StretchRect`, `ColorFill`, `ProcessVertices`, `Reset`.
   - `CameraDrawScope` восстанавливает (или сверяет с `V51-MAIN-VIEW`) матрицы и выставляет через `CameraTransformScope` FFP-трансформы `D3DTS_WORLD`, `D3DTS_VIEW`, `D3DTS_PROJECTION`.
2. **Перехват состояния буферов и деклараций** (`crates/prototype_rtx/src/bridge/vertex_range_guard.rs`):
   - `CreateVertexBuffer`, `CreateIndexBuffer`;
   - `SetVertexDeclaration` (slot 87), `SetIndices` (slot 104), `SetStreamSource` (slot 100), `SetTextureStageState` (slot 67);
   - `Lock`/`Unlock` буферов (через общий хук `particle_probe` / `particle_query_replay`) с инкрементом `vb_meta.version` / `ib_meta.version` при write-локе.
   - **Пробел жизненного цикла:** `IUnknown::Release` на `IDirect3DVertexBuffer9`, `IDirect3DIndexBuffer9` и `IDirect3DTexture9` **сейчас не перехватывается**.
3. **Маршрутизация материалов и спецэффектов** (`crates/prototype_rtx/src/bridge/texture_bridge.rs`):
   - `MaterialDrawScope` классифицирует каждый draw call по паре хешей `(PS, VS)`.
   - Для мировых мешей выбирает донорный сэмплер альбедо (через метаданные `D3DXGetShaderConstantTable`, проверенные правила `verified_albedo_sampler` или INI `[PS_*]`), копирует текстуру и 11 `SamplerState` в Stage 0, настраивает `D3DTSS_TEXCOORDINDEX`, выполняет `orig(DrawIndexedPrimitive)` и затем в `Drop` восстанавливает все изменённые стейты обратно.
4. **Внутренние хуки `prototypeenginef.dll` (уже работают, но не для геометрии):**
   - Камера: `RenderMainView` (`crates/prototype_rtx/src/engine/main_camera.rs`);
   - Видимость / Smart 360°: задачи фрустума и окклюзии (`crates/prototype_rtx/src/engine/visibility.rs`);
   - Освещение: `LightingManager::CollectFrameLights` (`crates/prototype_rtx/src/engine/lights.rs`).
   - Внутренние точки подачи геометрии Titanium уже разведаны в `docs/v58-static-mesh-api-plan.md` (`pure3d::Mesh::Render` = `D331 0x707280`, `pure3d::GpuSkin` = `D331 0x72DF10`), но ещё не захуканы.

### 1.2 Что уже реализовано для Remix API 1.0.0 и реальный ABI 32-битного моста

#### Уже работает в моде (`remix_api_client.rs`, `ffi/remix_api.rs`):
- Подключение `remixapi_InitializeLibrary` (`api=1.0.0`, `bridge=VerifiedV2`).
- `SetConfigVariable`, `SetGameValue`, `GetGameValue`.
- **Прямой свет** (`bridge/api_lights.rs`): `CreateLight` / `DestroyLight` / `DrawLightInstance` (в V59 активно: `engineRaw=102..124`, `point=7..8`, `spot=2`).
- **Атмосфера и цветокоррекция** (`bridge/api_atmosphere.rs`): `SetColorGrade`, `rtx.volumetrics.transmittanceColor`, `__proto.*` значения.
- **Детектор camera-cut** (`bridge/api_camera.rs`): сброс истории NRC/SHaRC и тримминг кешей при телепортах/выходе из меню.
- **Меши, материалы, текстуры и инстансы (`CreateMesh`, `CreateMaterial`, `CreateTexture`, `DrawInstance`) в коде пока не задействованы** (в `RemixApiInterface` поля объявлены как сырые `*mut c_void`, настройка `ApiStaticWorldEnabled=0` зарезервирована).

#### Бинарный аудит 41-слотовой таблицы `RemixApiInterface` в 32-bit `d3d9.dll` (v2.0.0):
По прямому разбору `remixapi_InitializeLibrary` (`RVA 0x66700`) в `E:\Prototype (2009)\Prototype\d3d9.dll` и парного сервера `.trex\NvRemixBridge.exe`:

| Функция / Расширение | 32-bit `d3d9.dll` | 64-bit `.trex\d3d9.dll` | Влияние на переезд геометрии |
|---|---|---|---|
| `CreateMaterial` / `DestroyMaterial` (слоты 1–2) | **REAL IPC** (`0x64DD0`/`0x65700`) | Есть | Работают. Поддерживают `OpaqueEXT`, `OpaqueSubsurfaceEXT`, `TranslucentEXT`, `PortalEXT`. **Отбрасывают `AssetKeyEXT`, `SpecGlossEXT`, `AlbedoTintEXT`.** |
| `CreateMesh` / `DestroyMesh` (слоты 3, 5) | **REAL IPC** (`0x65360`/`0x65790`) | Есть | Работают. **Отбрасывают все `pNext` (`AssetKeyEXT`, `MeshInfoRefreshGeometryEXT`)** с предупреждением `Unknown sType. Skipping`. |
| `CreateMeshBatched` (слот 4) | **`NULL`** | Есть | Создавать меши придётся по одному через `CreateMesh` (с жёстким лимитом на кадр, чтобы не было статтеров при стриминге). |
| `DrawInstance` (слот 7) | **REAL IPC** (`0x658B0`) | Есть | Работает. Поддерживает `BoneTransformsEXT (14)`, `BlendEXT (15)`, `ObjectPickingEXT (19)`, `ParticleSystemEXT (26)`. **Отбрасывает `GpuInstancingEXT (27)` и `MaterialOverrideEXT (32)`.** |
| `CreateTexture` / `DestroyTexture` (слоты 15–16) | **REAL IPC** (`0x65550`/`0x65820`) | Есть | Работают — позволяют загружать оригинальные текстуры для материалов без USD-замен. |
| `SetupCamera` (слот 6) | **`NULL`** | Есть | Камера остаётся на проверенном D3D9 `SetTransform` (`V51-MAIN-VIEW`). |
| `dxvk_GetTextureHash` (слот 23), `Add/RemoveTextureHash` (13–14) | **`NULL`** | Есть | Нельзя спросить хеш D3D9-текстуры у Remix напрямую — нужно считать его на стороне мода (`XXH3_64bits`). |
| `CreateRetainedInstance*` / `DrawRetainedInstances` | **Отсутствуют (`retained=0`)** | Есть | Пока нет 1-вызовного retained replay с 32-битного клиента; инстансы подаются через `DrawInstance` (плюс проверка `rtx.enableExternalPreservePath` на стороне Remix). |
| `RequestVramCompaction` / `GetVramStats` (слоты 37–39) | **`NULL`** | Есть | Выгрузка VRAM при стриминге кварталов должна управляться явным `DestroyMesh` / `DestroyMaterial` / `DestroyTexture` + LRU. |

### 1.3 Первопричина: почему ~97% геометрии уходит как `not static` и вызывает 2000+ BLAS refit

```mermaid
flowchart TD
    A["Prototype (Titanium)<br/>100% мира рисуется с VS 3.0 + PS 3.0"] --> B["Мод V59: CameraDrawScope + MaterialDrawScope<br/>Выставляет D3DTS_WORLD/VIEW/PROJ и Stage 0,<br/>НО оставляет VertexShader != NULL!"]
    B --> C["rtx.conf / user.conf:<br/>rtx.useVertexCapture = True"]
    C --> D["DXVK-Remix: programmableVS = 1<br/>Запуск Compute Shader VertexCapture каждый кадр"]
    D --> E["3001 / 3025 BlasEntries -> double-buffered<br/>2564 / 2645 инстансов -> not static<br/>2594 / 2645 -> not on preserve path"]
    E --> F["[AccelMem] merged: 0 buckets, 0 instances<br/>1813–2171 BLAS refit + 37–100 BLAS build КАЖДЫЙ КАДР"]
    F --> G["render thread CPU: 65–74 ms<br/>CS threads: 66–78 ms -> 12–15 FPS"]
```

По коду и бинарному анализу `.trex\d3d9.dll` причина доказана однозначно:

1. **Во всей кодовой базе мода `dev_set_vertex_shader(dev, NULL)` не вызывается ни для одного мирового draw call** — единственный вызов находится в `overlay/imgui_menu.rs:1251` для отрисовки меню.
2. Движок Prototype рендерит **даже простейшую статику зданий и дорог через программируемый Vertex Shader 3.0** (простое умножение `v0 * p3dWorldViewProjectionMatrix` без деформации и без скиннинга).
3. При включённом `rtx.useVertexCapture = True` (в `rtx.conf:33` и `user.conf:25`) DXVK-Remix для **любого** draw call с активным Vertex Shader (`programmableVS=1`) обязан прогонять его через GPU-захват `VertexCapture` в динамические `double-buffered` вершинные буферы.
4. Любой такой draw call внутри Remix автоматически получает флаг **`not static`**, поэтому:
   - не попадает в `mergeInstancesIntoBlas` (`merged: 0 buckets, 0 instances`);
   - не попадает в `preserve path` (`[SceneRetained]: not on the preserve path 2594`);
   - каждый кадр принудительно пересчитывается индивидуальным `BLAS refit` (~2000 раз за кадр).
5. При этом сами буферы игры **статичны**: `bridge64.log` фиксирует лишь **183–223 `VertexBuffer9_Unlock`/кадр** против **4043–4524 `DrawIndexedPrimitive`/кадр** (~95% вызовов читают неизменяемые VB/IB).
6. **Второй слой CPU-потерь** — сама D3D9-прослойка на 4500 draw calls: ~20 ms/кадр на `Device9Ex_DrawIndexedPrimitive` + ~5.9 ms на `StatePacket` (69 000 state setters) в `bridge64`, плюс ~14–16 ms/кадр в клиентском CPU нашего мода (`[V42-PERF-CPU]`).

---

## 2. Критическая проверка вектора (`CreateMesh` + `DrawInstance`)

### 2.1 Экспертное заключение
**Стратегический вектор абсолютно правильный.** Только перенос статики города (а затем жёсткой динамики) на прямой Remix API (`CreateMesh` + `DrawInstance`) решает **оба** узких места одновременно:
1. Полностью выводит статику из-под `VertexCapture` -> переводит в `static` -> включает `merged BLAS` и убирает ~2000 `BLAS refit`/кадр.
2. Снимает тысячи D3D9 `DrawIndexedPrimitive` и десятки тысяч `SetSamplerState` / `SetTransform` / `SetTexture` через 32→64 мост, а также сокращает клиентскую нагрузку `MaterialDrawScope` / `VertexRangeGuard`.

### 2.2 Подводные камни, которые необходимо учесть в дизайне

1. **Совместимость с 30 существующими USD PBR-модами (`rtx-remix/mods/`):**
   - Все пользовательские моды (`P1City`, `P1City2`, `P1MilitaryBase`, `P1interior`, `Tank`, `prototype_rtx_water` и др.) привязаны по шаблону `over "RootNode/Looks/mat_<16-HEX-HASH>"`.
   - Так как 32-битный мост **отбрасывает `AssetKeyEXT`** и не экспортирует **`dxvk_GetTextureHash`**, единственно надёжный способ сохранить 100% замен PBR-текстур — передавать в `remixapi_MaterialInfo::hash` **точный 64-битный `XXH3` хеш D3D9-текстуры** с Stage 0 (совпадающий байт-в-байт с хешером DXVK-Remix для верхнего мипа DXT1/DXT3/DXT5/BGRA8). В `math/texture_hash.rs` уже есть `long_texture_hash` (`> 240` байт); потребуется дополнить короткий путь (`<= 240` байт) и верифицировать 1-в-1 совпадение с хешами из `rtx.conf` и `P1City/mod.usda`.
   - Для текстур без USD-замены необходимо передавать базовую текстуру через `CreateTexture` (проверив на Этапе 1 точный формат передачи хэндла/пути в `MaterialInfoOpaqueEXT` на 32-bit мосте), чтобы ванильные здания не стали белыми/серыми.
2. **Многостримовые форматы вершин и `TRIANGLESTRIP`:**
   - Статика Манхэттена (`pure3d::Mesh`) использует 2 стрима (например, `Stream 0 stride=48`: `POSITION FLOAT4, NORMAL FLOAT4, TC7 FLOAT4` + `Stream 1 stride=12`: `COLOR0 UBYTE4N, TEXCOORD0 FLOAT2`), а также `TRIANGLELIST` и `TRIANGLESTRIP`, `BaseVertexIndex`, `StartIndex` и 16/32-битные индексы.
   - `CreateMesh` принимает плоский массив `RemixApiHardcodedVertex` (`position[3]`, `normal[3]`, `texcoord[2]`, `color u32`) и только `TRIANGLELIST`. Конвертер должен аккуратно распаковывать `FLOAT3`/`FLOAT4`/`SHORT4N`/`FLOAT16_4`/`UBYTE4N`, применять `BaseVertexIndex` + `stream_offset` и разворачивать `TRIANGLESTRIP` с чередованием порядка вершин на нечётных треугольниках (сохранение winding order).
3. **Стриминг города Titanium и переиспользование адресов VB/IB:**
   - При движении по Манхэттену движок постоянно выгружает и загружает `Cell`/`Region`-чанки. Адреса освобождённых D3D9 VB/IB/текстур переиспользуются.
   - Без перехвата `IUnknown::Release` на VB/IB/текстурах (или `pure3d::Mesh::~Mesh`), версионирования на `Lock(write)` и отложенного `DestroyMesh` / `DestroyMaterial` / `DestroyTexture` (с 5-кадровой задержкой retirement и LRU/TTL-эвикцией) неизбежны утечки VRAM и отрисовка «чужих» мешей по старым указателям.
4. **Нет `Retained Instances` и `MaterialOverrideEXT` на 32-bit мосте v2.0.0:**
   - Инстансы подаются через `DrawInstance` по одному на инстанс (всё равно существенно легче, чем D3D9 DIP + 15 state setters). При этом на 64-битной стороне Remix Plus v2 уже есть опция `rtx.enableExternalPreservePath` специально для оптимизации повторяющихся `DrawInstance`.
   - Отсутствие `MaterialOverrideEXT` означает, что на Этапе 4 для перекрашиваемых машин (`vehicle_paint`) потребуется кеш квантованных `MaterialHandle` (64–128 слотов) либо отдельный лёгкий меш-алиас под цвет.
5. **Изоляция спецпроходов и скиннинга:**
   - На ранних этапах нельзя переводить в API: скиннинг (`BLENDWEIGHT`/`BLENDINDICES` в `VertexDeclaration` — Алекс, NPC, заражённые), частицы, дым, воду, декали, полупрозрачные (`ALPHABLENDENABLE != 0`) и `facade_glow` (второй проход окон). Отбор только по жёсткому белому списку/фильтру.

### 2.3 Есть ли более быстрый промежуточный шаг? **Да — Этап 0 (`FFP Static Bypass`)**

Перед написанием полного конвертера `CreateMesh` + `CreateMaterial` существует **крайне выгодный промежуточный шаг (~150–200 строк кода, 1 итерация)**:

- **Идея:** Для проверенных статических непрозрачных мешей города (не-`DYNAMIC` VB, без `BLENDWEIGHT`/`BLENDINDICES`/`POSITIONT`, `POSITION` = `FLOAT3`/`FLOAT4`, `ALPHABLENDENABLE == 0`, валидная матрица `D3DTS_WORLD` уже выставлена `CameraDrawScope`) временно выставлять `dev_set_vertex_shader(dev, NULL)` в `MaterialDrawScope` (с восстановлением в `Drop`).
- **Почему его стоит сделать прямо перед Этапом 1:**
  1. **Нулевой риск для 30 USD PBR-модов:** текстуры остаются родными D3D9, а в `rtx.conf:30` правило `rtx.geometryAssetHashRuleString = texcoords,indices,geometrydescriptor,vertexlayout` **не включает `vertexshader`** — хеши ассетов и `mat_<HASH>` остаются на 100% прежними.
  2. **Мгновенно отключает `VertexCapture` для статики** (`programmableVS=0`): Remix впервые помечает город как `static`, включает **`merged BLAS`** (`mergeInstancesIntoBlas`) и **`Enable Preserve Path`**, и сбрасывает `BLAS refit` с ~2000/кадр до нескольких сотен.
  3. **Даёт точный A/B-замер и готовый белый список для Этапа 1:** сразу разделяет, сколько из 74 мс давал `VertexCapture + BLAS refit`, а сколько остаётся на 4500 D3D9 draw calls в `bridge64`, и выявляет любые VS со скрытой деформацией/квантованием вершин до переезда на `CreateMesh`.
- **Важно:** Этап 0 **не заменяет** Remix API — он снимает первую, самую тяжёлую часть CPU-ботлнека (~40–55 ms в Remix), а Этапы 1–4 поверх него убирают оставшиеся 4500 D3D9 draw calls, 69 000 state setters и ~15 ms клиентского CPU.

---

## 3. Поэтапный план внедрения

```mermaid
flowchart LR
    S0["Этап 0<br/>FFP Static Bypass<br/>SetVertexShader(NULL)"] --> S1["Этап 1<br/>Пилот Remix API<br/>1 класс статики"]
    S1 --> S2["Этап 2<br/>Жизненный цикл VB/IB<br/>Release + LRU + Стриминг"]
    S2 --> S3["Этап 3<br/>Вся статика города<br/>+ AlphaTest + Facade"]
    S3 --> S4["Этап 4<br/>Жёсткая динамика<br/>Авто / Танки / Пропы"]
    S4 --> S5["Этап 5<br/>pure3d::Mesh::Render<br/>+ ExternalPreserve / Retained"]
```

Все этапы работают в **гибридном режиме** с раздельными переключателями в ImGui (`Insert`/`F10`) и `[RemixApi]` в `prototype_rtx.ini` (горячая перезагрузка по `F9`, мгновенный откат на D3D9).

---

### Этап 0 — Быстрый промежуточный шаг: D3D9 FFP Static Bypass (`SetVertexShader(NULL)`)
- **Объём работ:**
  - Классификатор чистой статики по `VertexDeclaration` (`POSITION FLOAT3/FLOAT4`, без `BLENDWEIGHT`/`BLENDINDICES`/`POSITIONT`), `VB.usage` (`!DYNAMIC`), `ALPHABLENDENABLE == 0`, без воды/частиц/дыма/краски авто/`facade_glow`.
  - В `MaterialDrawScope` под тумблером `[RemixApi] StaticFfpBypass` (и в ImGui): временный `dev_set_vertex_shader(dev, NULL)` (плюс проверка, достаточно ли одного VS=NULL или нужен и PS=NULL) с возвратом в `Drop`.
  - Телеметрия `[V60-STATIC-FFP]` в лог и меню: `ffpStaticDraws`, `keptVsDraws`, топ VS-хешей.
- **Критерии проверки:**
  - `remix-dxvk.log` `[AccelMem]`: `merged: >0 buckets, >0 instances` (вместо `0`); падение `double-buffered` и `BLAS refit` с ~2000/кадр до `<300–500/кадр`.
  - `remix-dxvk.log` `[SceneRetained]`: резкое снижение `not static` и `not on the preserve path`.
  - В игре: все PBR-материалы (`P1City`, `P1City2`, дороги) выглядят идентично при переключении тумблера в ImGui, нет смещённой/пропавшей геометрии, измеримый рост FPS.

---

### Этап 1 — Минимальный рабочий прототип Remix API (1 класс статики)
- **Объём работ:**
  - Бинарная верификация и FFI-описания в `ffi/remix_api.rs` с compile-time `size_of`/`offset_of` проверками для `RemixApiMeshInfo`, `RemixApiMeshInfoSurfaceTriangles`, `RemixApiHardcodedVertex`, `RemixApiMaterialInfo`, `RemixApiMaterialInfoOpaqueEXT`, `RemixApiTextureInfo` + обёртки в `remix_api_client.rs` (`create_mesh`, `destroy_mesh`, `create_material`, `destroy_material`, `create_texture`, `destroy_texture`, `draw_instance`).
  - Полный `XXH3_64bits` хешер верхнего мипа D3D9-текстур (DXT1/DXT3/DXT5/BGRA8, короткий + длинный путь) с юнит-тестами и сверкой 1-в-1 против хешей в `P1City/mod.usda` / `rtx.conf`.
  - Новый модуль `bridge/api_static_mesh.rs`:
    - Перехват **одного** массового и чистого непрозрачного класса статических мешей города (выбранного по статистике Этапа 0 — без `facade_glow`, без альфа-бленда).
    - Однократная распаковка VB/IB (поддержка multi-stream, `BaseVertexIndex`, `StartIndex`, `TRIANGLELIST`/`TRIANGLESTRIP`) в `RemixApiHardcodedVertex` -> `CreateMesh` (с лимитом холодных созданий на кадр, например `<= 16–32/кадр`, чтобы не было фризов).
    - Кеш `MeshHandle` по `(vb0, vb1, ib, decl, base_vertex, start_index, prim_count, vb_ver, ib_ver, mat_hash)` и `MaterialHandle` по `mat_hash` (с `CreateTexture` для fallback-альбедо).
    - На каждом кадре: `DrawInstance(mesh, world_3x4, double_sided)` + подавление D3D9 `DrawIndexedPrimitive` (`skip_draw = true`).
  - Тумблер в ImGui `API Static Pilot` (`D3D9 fallback` / `Remix API`) и телеметрия `[V60-API-MESH]` (в логе и на вкладке Diagnostics): `meshesCached`, `materialsCached`, `texturesCached`, `instancesDrawn`, `d3d9Suppressed`, `apiCreates`, `apiDestroys`, `evicted`, `fallbackDraws`.
- **Критерии проверки:**
  - `remix-dxvk.log` `[Perf]`: появляется ненулевое `API draws X.X for N` (ранее `0.0 for 0.0`).
  - `bridge64.log`: `Device9Ex_DrawIndexedPrimitive` падает точно на `d3d9Suppressed`.
  - В игре: живое переключение `D3D9 <-> Remix API` в ImGui не вызывает исчезновения, сдвигов, выворота нормалей или слетания PBR-текстур из `rtx-remix/mods/`.

---

### Этап 2 — Жизненный цикл буферов, стриминг Манхэттена и защита VRAM
- **Объём работ:**
  - Хуки `IUnknown::Release` на `IDirect3DVertexBuffer9`, `IDirect3DIndexBuffer9` и `IDirect3DTexture9` (при обнулении refcount немедленная пометка связанных `MeshHandle` / `MaterialHandle` / `TextureHandle` на отложенное уничтожение).
  - Инвалидация при `Lock` без `D3DLOCK_READONLY` и полный сброс при `Device::Reset` / выходе из игры.
  - Интеграция с 5-кадровой очередью отложенного освобождения (`vram_guard.rs`) + жёсткие лимиты кеша (например, `MAX_API_MESHES = 4096`, `MAX_API_MATERIALS = 1024`, `TTL = 300` неиспользуемых кадров + тримминг на `CameraCut::Teleport` / `MenuResume`).
  - Учёт API-ресурсов в `[V59-VRAM]` / `[V60-API-MESH]`.
- **Критерии проверки:**
  - 10–15 минут скоростного перемещения/полёта по всему Манхэттену: в `[AccelMem]` (`scene geometry`, `accel`, `app textures`) и `[V60-API-MESH]` потребление памяти выходит на стабильное плато.
  - 0 «фантомных» или перепутанных мешей при стриминге кварталов, 0 крашей при `Alt+Tab`, загрузке сохранения и перезапуске миссии.

---

### Этап 3 — Вся статика города + AlphaTest + перенос `facade_glow` в материалы API
- **Объём работ:**
  - Расширение покрытия на все верифицированные статические классы: здания, дороги, тротуары, крыши, инфраструктура, непрозрачный `midground`.
  - Поддержка `alpha-test` статики (листва, решётки, ограды) с передачей `alphaTestEnabled` / `alphaTestRef` в `OpaqueEXT` и сохранением совместимости с OMM (`Opacity Micromap`).
  - Интеграция `facade_glow`: вместо второго геометрийного D3D9 draw call (который добавлял десятки лишних проходов в кадр) привязка 512×512 emissive-маски напрямую в `OpaqueEXT::emissiveColorTexture` + `emissiveIntensity`.
  - Раздельные тумблеры в ImGui: `City Opaque`, `City AlphaTest`, `Roads`, `Facade Emissive`.
- **Критерии проверки:**
  - `bridge64.log`: `Device9Ex_DrawIndexedPrimitive` падает с 4500–5600/кадр до **`<1200–1500/кадр`**; `SetSamplerState` и `SetTransform` падают в 3–4 раза.
  - `remix-dxvk.log`: `merged BLAS` охватывает всю статику города; `BLAS refit` падает с ~2000 до **`<200–350/кадр`**; `render thread CPU` снижается с 65–74 ms до **`<20–30 ms`**.
  - Игра возвращается из CPU-bound в **GPU-bound (>95% GPU busy)** в центре Манхэттена в `mode=4` (Smart 360°).

---

### Этап 4 — Жёсткая динамика (транспорт, танки, вертолёты, физические пропы)
- **Объём работ:**
  - Перевод жёстких динамических объектов (статический VB/IB, изменяющаяся каждый кадр мировая матрица `D3DTS_WORLD`): автомобили, танки, вертолёты, физические пропы.
  - Меш создаётся один раз (`CreateMesh`), каждый кадр в `DrawInstance` обновляется только 3×4 матрица -> **0 `BLAS refit`**, только дешёвое обновление трансформа в TLAS.
  - Поддержка краски авто (`vehicle_paint`) через пул квантованных `MaterialHandle` (64–128 слотов) с сохранением `prototype_rtx_vehicle_pbr`, `Tank/mod.usda` и `helicopter/mod.usda`.
  - Раздельный тумблер в ImGui: `Rigid Dynamic (Vehicles & Props)`.
- **Критерии проверки:**
  - Транспорт, танки и вертолёты в движении рендерятся без артефактов, рассинхронизации колёс/кузова и без роста `BLAS refit`; PBR-моды техники работают корректно.

---

### Этап 5 — Прямой перехват `pure3d::Mesh::Render` и дальнейшая оптимизация
- **Объём работ:**
  - При сохранении заметного клиентского CPU-оверхеда на D3D9-вызовах движка — перехват напрямую на `pure3d::Mesh::Render` (`D331 0x707280`), полностью обходящий D3D9 state-машину движка для статических чанков.
  - Проверка и настройка `rtx.enableExternalPreservePath` в Remix Plus v2 для минимизации CPU-подготовки повторяющихся `DrawInstance` на 64-битной стороне.
  - Адаптер под `Retained Instances` (`remixapi_CreateRetainedInstances` / `DrawRetainedInstances`), автоматически активируемый при обновлении 32-битного моста Remix Plus v2.x.
- **Критерии проверки:**
  - Клиентский CPU, `bridge64` и `render thread CPU` не ограничивают частоту кадров; стабильный GPU-bound рендер по всему Манхэттену.

---

## 4. Сводная матрица контроля и безопасности

| Ограничение | Как обеспечивается в архитектуре |
|---|---|
| **Скиннинг, частицы, UI не трогаем** | Жёсткий фильтр по `VertexDeclaration` (запрет `BLENDWEIGHT`/`BLENDINDICES`/`POSITIONT`), `ALPHABLENDENABLE == 0`, исключение пар `particles_policy` / `smoke_bridge` / `window_glow` / `water` — всё остаётся на D3D9/FFP-фолбэке. |
| **Безопасная отладка и замер FPS** | Независимые переключатели в ImGui (`Insert`/`F10`) и `[RemixApi]` в `prototype_rtx.ini` для каждого класса геометрии (мгновенное переключение `Remix API <-> D3D9` в реальном времени). |
| **Совместимость с USD PBR-модами** | На Этапе 0 — нативные D3D9 текстуры без смены хешей; на Этапах 1–4 — точный `XXH3_64bits` хеш верхнего мипа D3D9-текстуры в `remixapi_MaterialInfo::hash` + сверка с `rtx-remix/mods/*/mod.usda`. |
| **Отсутствие утечек при стриминге** | Хуки `Release` на VB/IB/Texture + версионирование на `Lock(write)` + 5-кадровая очередь retirement (`vram_guard.rs`) + LRU/TTL-эвикция с явным `DestroyMesh` / `DestroyMaterial` / `DestroyTexture`. |
