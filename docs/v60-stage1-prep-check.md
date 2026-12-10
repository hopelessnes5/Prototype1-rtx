> Историческое исследование и план для конкретных версий runtime; предложения не означают реализации в текущем коде. См. [индекс](INDEX.ru.md).

# Prototype RTX Compatibility — V60 Stage 1 Prep Recon

Предварительный бинарный и проектный аудит перед переходом к Этапу 1 (`CreateMesh` + `CreateTexture` + `CreateMaterial` + `DrawInstance` через Remix API 1.0.0 в Remix Plus v2.0.0).

Все выводы ниже подтверждены статическим анализом кода проекта (`E:\prototype-rtx`), живыми логами рантайма (`bridge32.log`, `bridge64.log`, `prototype_rtx.log`), полным дизассемблированием бинарников установленного Remix Plus v2.0.0 и полным сканированием папки `rtx-remix\mods\` в `E:\Prototype (2009)\Prototype`.

---

## 1. Пулы и флаги (`Pool` / `Usage`) статических VB/IB и текстур Prototype 1 — нужен ли CPU shadow copy?

### 1.1. Вершинные и индексные буферы (`IDirect3DVertexBuffer9` / `IDirect3DIndexBuffer9`)

- **Наблюдаемое поведение движка (`Titanium` / `PDDI`):**
  - Статическая геометрия мира (кварталы Манхэттена, дороги, тротуары, фасады, пропы окружения) создаётся в **`D3DPOOL_MANAGED`** с флагом **`D3DUSAGE_WRITEONLY`**.
  - В `crates/prototype_rtx/src/bridge/vertex_range_guard.rs` уже реализованы перехваты `IDirect3DDevice9::CreateVertexBuffer` и `CreateIndexBuffer`, которые снимают `D3DUSAGE_WRITEONLY` у всех `D3DPOOL_MANAGED`-буферов. Благодаря этому данные статических VB/IB гарантированно читаются напрямую через `Lock(..., D3DLOCK_READONLY)`.
  - Профилирование `bridge64.log` (`[PerfBridge]`) показывает `4043–4524` вызовов `DrawIndexedPrimitive` за кадр при всего `183–223` вызовах `VertexBuffer9_Unlock` за кадр — более **95%** буферов города являются однократно записываемой статикой.
  - Динамическая геометрия (частицы, UI, процедурные трейлы/эффекты) создаётся в **`D3DPOOL_DEFAULT`** с `D3DUSAGE_DYNAMIC | D3DUSAGE_WRITEONLY` (что уже фиксируется `particle_probe` и `vertex_range_guard`).

- **Вердикт по VB/IB для Этапа 1:**
  - **Постоянный CPU shadow copy на `Lock`/`Unlock` НЕ требуется** для статических `D3DPOOL_MANAGED`-буферов.
  - На холодном промахе кэша (`CreateMesh`) достаточно однократно заблокировать VB и IB с `D3DLOCK_READONLY`, распаковать 2-стримовую геометрию (`Stream 0`: `POSITION FLOAT4`, `NORMAL FLOAT4`; `Stream 1`: `COLOR0 UBYTE4N`, `TEXCOORD0 FLOAT2`) и индексный диапазон в `remixapi_MeshInfoSurfaceTriangles`, передать в `CreateMesh` и немедленно разблокировать буферы.
  - Любые `D3DPOOL_DEFAULT` / `D3DUSAGE_DYNAMIC`-буферы остаются на D3D9-пути (при необходимости миграции динамики в будущих этапах можно опционально задействовать уже существующий `BufferMirror`).

### 1.2. Текстуры статического мира (`IDirect3DTexture9`)

- **Наблюдаемое поведение движка:**
  - По `crates/prototype_rtx/src/bridge/texture_bridge.rs` (`is_managed_diagnostic_texture`), логам `bridge32.log`/`bridge64.log` (`Surface9_UnlockRect` в фазе стриминга) и бинарной проверке `prototypeenginef.dll` (в секции `.text` **ноль** вызовов `IDirect3DDevice9::UpdateTexture`; 3 найденных строковых символа с подстрокой `UpdateTexture*` — имена свойств системы частиц вроде `UpdateTextureLinear_PointSprite`), все диффузные текстуры статической архитектуры создаются в **`D3DPOOL_MANAGED`** с **`Usage == 0`** в форматах `DXT1` / `DXT3` / `DXT5` (и реже `A8R8G8B8` / `X8R8G8B8`) и загружаются через `LockRect`/`UnlockRect` при стриминге сектора.

- **Вердикт по текстурам для Этапа 1:**
  - **Перехват `UpdateTexture` и постоянный CPU shadow copy для текстур НЕ требуются.**
  - На холодном создании материала достаточно один раз заблокировать мип-уровни `IDirect3DTexture9*` через `LockRect(..., D3DLOCK_READONLY)`, вычислить точный 64-битный `XXH3` хеш (совпадающий с `mat_<16-HEX>` в Remix) и передать сырые BC/DXT мип-байты в `CreateTexture`.
  - **Обязательный предохранитель:** проверять `desc.Pool == D3DPOOL_MANAGED && (desc.Usage & (D3DUSAGE_RENDERTARGET | D3DUSAGE_DEPTHSTENCIL | D3DUSAGE_DYNAMIC)) == 0`; любые `D3DPOOL_DEFAULT` / render-target / процедурные текстуры безопасно откатываются на D3D9.
  - **Обязательное требование для Этапа 2 (инвалидация кэша при стриминге):** перехватить `IUnknown::Release` у закэшированных VB/IB/Texture (либо проверять поколение/уничтожение при `Release -> 0`), чтобы исключить коллизии при повторном выделении того же адреса COM-указателя после выгрузки квартала.

---

## 2. Точный бинарный механизм связывания `CreateTexture` -> `CreateMaterial` (`OpaqueEXT`) в Remix Plus v2.0.0

Проанализированы все три исполняемых модуля установленного стека Remix Plus v2.0.0 в `E:\Prototype (2009)\Prototype\`:
1. `d3d9.dll` (32-битный клиентский мост)
2. `.trex\NvRemixBridge.exe` (64-битный серверный мост)
3. `.trex\d3d9.dll` (64-битный DXVK Remix runtime)

### 2.1. Что делает `CreateTexture`

- **Цепочка вызовов:**
  - `32-bit d3d9.dll` (`RVA 0x65550`) -> IPC -> `NvRemixBridge.exe` (`0x140014AB6..0x1400152F6`, вызов на `0x1400151E6`) -> `.trex\d3d9.dll` (`0x1802F3EC0` / `0x1802F64C0` -> `0x180638260` -> CS thread `0x180637BF0`).
- **Входная структура:** `RemixApiTextureInfo` (`sType == 25 / 0x19`: `hash: u64`, `width`, `height`, `mipLevels`, `format`, `isSrgb`, `replaceExisting`, `data: *const u8`, `dataSize`).
- **Поведение на стороне `.trex\d3d9.dll`:**
  - Создаёт Vulkan-изображение `DxvkImage` (debug-имя `"Remix API uploaded texture"`), заливает все мип-уровни из `data`.
  - Записывает `info.hash` в `imageView->hash` (`[rdx+0xD8]`).
  - Регистрирует `TextureRef` в хеш-таблице `RtxTextureManager::m_textureTable` по ключу `info.hash` (`call 0x180564BC0`, вставка в карту по `[r15+0x58]/[r15+0x68]` в `0x1806380D2`).
  - Возвращает `*out_handle = info.hash` (приведённый к `remixapi_TextureHandle`). В 32-битном мосте этот 64-битный хендл оборачивается в последовательный 32-битный client handle (нужный только для последующего `DestroyTexture`) — **как число он в `CreateMaterial` не передаётся**.

### 2.2. Как `CreateMaterial` (`MaterialInfo` + `OpaqueEXT`) привязывает текстуру из `CreateTexture`

- **Сериализация на 32-битном мосте (`d3d9.dll`, `RVA 0x64DD0`):**
  - `MaterialInfo` (`0x8EE90`, 56 байт): сериализует `hash` (`+0x08`) и 4 широкие UTF-16 строки `wchar_t*` (`remixapi_Path`, `+0x10..+0x1C`: `albedoTexture`, `normalTexture`, `tangentTexture`, `emissiveTexture`).
  - `OpaqueEXT` (`sType == 5`, `0x8EEE0`, 108 байт): сериализует `roughnessTexture`, `metallicTexture`, `heightTexture` как UTF-16 строки `wchar_t*`.
  - Поддерживаемые 32-битным мостом pNext-расширения материалов: `sType = 3` (`PortalEXT`), `4` (`TranslucentEXT`), `5` (`OpaqueEXT`), `18` (`OpaqueSubsurfaceEXT`). Расширения `AssetKeyEXT` / `SpecGlossEXT` / `AlbedoTintEXT` 32-битным мостом отбрасываются.

- **Резолвинг пути текстуры на потоке CS в `.trex\d3d9.dll` (`0x1802EF0A0` -> `0x1802FA560` -> `loadTextureFromPath` `0x1802E94D0`):**
  - **ДО** обращения к файловой системе `0x1802E94D0` вызывает функцию **`0x180639980(dxvkContext, &std_wstring_path, &outTextureRef)`**.
  - По дизассемблированию `0x180639980..0x180639B73` алгоритм следующий:
    1. Конвертирует `std::wstring` путь в ASCII/UTF-8 (`0x1801D92E0`).
    2. Проверяет, что длина `> 2` (`cmp qword ptr [rsp+70h], 2`), символ `[0] == '0'` (`0x30`) и символ `[1] == 'x'` или `'X'` (`0x78` / `0x58`).
    3. Парсит hex-строку через `strtoull(str, &endptr, 16)` (`mov r8d, 0x10; call [0x18099E228]`) в регистр `r13` (`u64 hash`).
    4. Ищет `r13` напрямую в карте `RtxTextureManager` (`[r15+0x58]/[r15+0x68]`, сравнение ключа записи `[rax+0x20] == r13`) — **в той же самой таблице, которую заполняет `CreateTexture` (`0x1806380D2`)**.
    5. Если запись найдена — немедленно возвращает `true` и готовый `TextureRef` из VRAM (ноль дискового I/O). Если не найдена — переходит к обычной загрузке файла с диска.

### 2.3. Готовый рецепт для Этапа 1 (ноль файлов на диске, 100% сохранение оригинальных и модовых PBR-текстур)

1. Для Stage 0 `IDirect3DTexture9*` вычислить точный 64-битный `XXH3`-хеш `H`, совпадающий с `mat_<16-HEX>` в Remix.
2. Если `H` ещё не загружен в сессии — однократно вызвать `CreateTexture` с `hash = H` и сырыми мипами из `LockRect(D3DLOCK_READONLY)`.
3. Вызвать `CreateMaterial` с:
   - `MaterialInfo::hash = H`
   - `MaterialInfo::albedoTexture = L"0x<16-HEX-H>"` (UTF-16 wide-string с нулевым терминатором, например `L"0x1A2B3C4D5E6F7788\0"`).
4. **Результат:**
   - Если в `rtx-remix/mods/` есть USD-оверрайд `over "RootNode/Looks/mat_<16-HEX-H>"` — Remix автоматически применит кастомный PBR-материал мода.
   - Если мода на эту текстуру нет — Remix возьмёт загруженный через `CreateTexture` оригинал из VRAM по пути `"0x<16-HEX-H>"` без белых/серых заглушек и без записи временных DDS на диск.

---

## 3. Аудит установленных модов в `rtx-remix\mods\` (`mesh_<HASH>` vs `mat_<HASH>`)

Просканированы все **66** USD/USDA-файлов во всех **30** подкаталогах `E:\Prototype (2009)\Prototype\rtx-remix\mods\` (бинарных `PXR-USDC` `.usd` файлов — **0**, все 66 — текстовые `.usda`).

### 3.1. Общий итог

- **Замена статической геометрии города (`mesh_<HASH>` geometry replacement): 0 модов.**
- Все крупные моды города, дорог, воды и техники (`P1City`, `P1City2`, `prototype_rtx_vehicle_pbr` — 92 материала, `prototype_rtx_water`, `Tank`, `helicopter`, `USS_Ronald_Reagan`, `WaterTower`, `Damaged_Tank` и остальные) переопределяют **исключительно `mat_<HASH>`**.
- **7 модов содержат суммарно 16 ссылок на `mesh_<HASH>`**, и **все 16** представляют собой **якоря USD-светильников** (`RectLight`, `SphereLight`, `DiskLight`, `CylinderLight`), прикреплённых к существующим мешам (плюс один тег `remix_category:world_ui = 0`), без замены геометрии меша.

### 3.2. Полный реестр всех 16 `mesh_<HASH>` в установленных модах

| Мод / файл | Кол-во | `mesh_<HASH>` | Назначение в USD |
|---|---:|---|---|
| `AlexMod2\mod.usda` | 1 | `mesh_BA9DB623E79FC648` | `DiskLight` |
| `Dana_apartments\mod.usda` | 1 | `mesh_33F69281C100B731` | `SphereLight` |
| `P1McMullen2\mod.usda` | 6 | `mesh_23B72D09F8492466`, `mesh_2BFA8E537E743CF9`, `mesh_4F0DD3A99199869D`, `mesh_8B7E7FAC49132B50`, `mesh_8ECA2B97226B759A`, `mesh_BFB58D2743258656` | `RectLight` / `SphereLight` / `DiskLight` |
| `P1MilitaryBase\mod.usda` | 3 | `mesh_B3C40AC64816218E`, `mesh_C368F2ECC1071A31`, `mesh_F8F8EFD096F91A4F` | `RectLight` / `DiskLight` |
| `P1interior\mod.usda` | 2 | `mesh_A459AEFD0FFB999B`, `mesh_D4365A90B1441E85` | `RectLight` + `remix_category:world_ui = 0` |
| `bolven_prototype\light.usda` | 2 | `mesh_2083936AC12B8D09`, `mesh_A29AAB547923029F` | `SphereLight` / `CylinderLight` (уличные фонари) |
| `ragland\mod.usda` | 1 | `mesh_05B44E903A884991` | `SphereLight` (интерьер морга) |

### 3.3. Архитектурный вывод для Этапа 1

- Массовый перенос статической геометрии города (здания, дороги, кварталы, крупные пропы) на `CreateMesh` + `DrawInstance` **полностью совместим** с текущим набором модов, т. к. ни один мод не подменяет их меши — все моды привязаны к `mat_<HASH>`, который сохраняется рецептом из раздела 2.3.
- Чтобы **не потерять ни одного из 16 USD-светильников** (в частности уличные фонари из `bolven_prototype\light.usda` и интерьерные лампы в `P1McMullen2`, `P1MilitaryBase`, `P1interior`, `ragland`, `Dana_apartments`, `AlexMod2`), в Этапе 1 следует:
  1. Оставлять мелкие ламповые/эмиссивные меши светильников (либо конкретные исключения по текстурному/геометрическому хешу в INI-списке) на D3D9-пути, **или**
  2. Вычислять совместимый geometry hash для `CreateMesh` (для тех же мешей), если они всё же переводятся на Remix API.
- На старте Этапа 1 самый безопасный и простой вариант — оставить светильники/интерьерные якоря (мелкие меши с малым числом примитивов или эмиссивные материалы) на D3D9, а через `CreateMesh` + `DrawInstance` гнать всю тяжёлую статику города.
