> Historical research and proposals for specific runtime binaries, not a statement of current implementation. See the [documentation index](INDEX.ru.md).

# Prototype RTX Compatibility — V58 Phase 2 Technical Reconnaissance & ABI Audit

> **Status:** Reconnaissance complete (V58 Phase 1 ships Camera/Cuts, Atmosphere/ColorGrade, and Direct Engine Lights; D3D9 world geometry rendering and `vertex_range_*` remain untouched in V58).
> **Target runtime:** Remix Plus v2.0.0 (`RemixProjGroup/dxvk-remix`, 32-bit bridge `d3d9.dll` SHA-256 `DE1A57DC85B4546177F41FECE3A0A248B935CC26F0E31CDCD20FA1853815B4EC`, size `1,013,248` bytes).
> **Target game binaries:** Both verified `prototypeenginef.dll` builds:
> - Steam / reference (`18E4`): `18E4219525509CCB2E5F0D81D4BCA2CC41C113F9D261CC6DCC8937CE2E56A84B`
> - Installed live (`D331`): `D331BE205BDDE99897952EE88261AB7E63C5C65E36A4660E2A367886A3537071`

---

## 1. Hard ABI Audit of 32-Bit Remix Plus v2.0.0 Bridge (`d3d9.dll`)

Disassembly of `remixapi_InitializeLibrary` (`RVA 0x66700`), every populated slot, and the PE export table of `E:\Prototype (2009)\Prototype\d3d9.dll` (cross-checked against `public/include/remix/remix_c.h` and `docs/RemixApi-Migration.md` Section 7) established the exact 32-bit bridge ABI surface.

### 1.1 Why `retained=0`, `memPressure=0`, `hostSettings=0`, and `setupCamera=0`

These features are **genuinely absent from the 32-bit bridge DLL (`d3d9.dll`)** in Remix Plus v2.0.0 — NOT missed due to wrong names or wrong struct offsets:

- `d3d9.dll` exports **only 8 Remix API symbols**:
  - `remixapi_InitializeLibrary`
  - `remixapi_RegisterCallbacks`
  - `remixapi_SetColorGrade` (**async IPC**, `cmd 0x19`)
  - `remixapi_SetColorGradePreset` (sync IPC)
  - `remixapi_MixColorGradePresets` (sync IPC)
  - `remixapi_GetColorGrade` (sync IPC)
  - `remixapi_SaveColorGradePreset` (sync IPC)
- **64-bit-only exports (present in `.trex\d3d9.dll`, NOT bridged to 32-bit `d3d9.dll`):**
  - `remixapi_CreateRetainedInstance` / `CreateRetainedInstances` / `UpdateRetainedInstances` / `DestroyRetainedInstances` / `DrawRetainedInstances`
  - `remixapi_RegisterHostSetting` / `GetHostSettingsGeneration` / `GetHostSettingValue` / `SetHostSettingValue` / `ClearHostSettings`
  - `remixapi_GetMemoryPressure`
  - `remixapi_ConfigureExternalFrame`

### 1.2 Exact 41-Slot `remixapi_Interface` Table Audit (`sizeof == 164` bytes on `i686`)

| Slot | Method | 32-bit Bridge Status | Verified Notes / Impact |
|---:|---|---|---|
| 1–2 | `CreateMaterial` / `DestroyMaterial` | **REAL IPC** (`0x64DD0` / `0x65700`) | Forwards `OpaqueEXT`, `OpaqueSubsurfaceEXT`, `TranslucentEXT`, `PortalEXT`. **Drops `AssetKeyEXT`, `SpecGlossEXT`, `AlbedoTintEXT` with warning.** |
| 3, 5 | `CreateMesh` / `DestroyMesh` | **REAL IPC** (`0x65360` / `0x65790`) | **Drops ALL `pNext` (`AssetKeyEXT`, `MeshInfoRefreshGeometryEXT`)** with `[remixapi_CreateMesh] Unknown sType. Skipping.`. |
| 6 | `SetupCamera` | **`NULL`** | 32-bit bridge feeds camera via D3D9 `SetTransform(VIEW/PROJECTION)`. V58 checks `setup_camera.is_some()` dynamically and falls back cleanly to verified `V51-MAIN-VIEW` D3D9 transforms + NRC/GameValue camera-cut reset. |
| 7 | `DrawInstance` | **REAL IPC** (`0x658B0`) | Forwards `BoneTransformsEXT (14)`, `BlendEXT (15)`, `ObjectPickingEXT (19)`, `ParticleSystemEXT (26)`. **Drops `GpuInstancingEXT (27)` & `MaterialOverrideEXT (32)`.** |
| 8, 10, 11 | `CreateLight` / `DestroyLight` / `DrawLightInstance` | **REAL IPC** (`0x646E0` / `0x65670` / `0x65D60`) | Forwards ALL 7 light EXTs (`Distant`, `Cylinder`, `Disk`, `Rect`, `Sphere`, `Dome`, `USD`). Assigns sequential `u32` client handle. |
| 12 | `SetConfigVariable` | **REAL IPC** (`0x65DF0`) | Verified primary runtime option channel (`rtx.fallbackLight*`, `rtx.neuralRadianceCache.resetHistory`, `rtx.volumetrics.transmittanceColor`, `rtx.skyProvider.worldChangeCount`). |
| 15–16 | `CreateTexture` / `DestroyTexture` | **REAL IPC** (`0x65550` / `0x65820`) | Usable in Phase 2 for direct texture uploads. |
| 30, 31, 33 | `GetUIState`, `SetUIState`, `AutoInstancePersistentLights` | **NO-OP STUBS** | Log a one-time warning and return without IPC. |
| 34 | `UpdateLightDefinition` | **NO-OP STUB (`0x673D0`)** | Logs warning and returns without IPC! V58 marks `update_light_definition_real=0` and updates dynamic lights via `DestroyLight(old)` + `CreateLight(new_hash_with_bumped_generation)` so `Present` never drops same-frame matching hashes (`docs_RemixApi-Migration.md:191-193`). |
| 36, 40 | `SetGameValue` / `GetGameValue` | **REAL sync IPC** (`0x670F0` / `0x663D0`) | Works cleanly for `__proto.in_world`, `__proto.sun_elevation`, `__proto.fog_density`, `__proto.camera_cut`. |
| 37–39 | `RequestVramCompaction`, `GetVramStats`, `RequestTextureVramFree` | **`NULL`** | Not bridged to 32-bit; Manhattan block unloading VRAM compaction requires a bridge update (or D3D9 resource eviction + `DestroyMesh`/`DestroyTexture`). |

### 1.3 Verified `i686` Struct Sizes & Offsets (Compile-Time Asserted in `ffi/remix_api.rs`)

- `RemixApiInitializeLibraryInfo`: `16 B` (`version @ +8`)
- `RemixApiLightInfo`: `40 B` (`hash @ +8`, `radiance @ +16`, `is_dynamic @ +28`, `ignore_view_model @ +32`)
- `RemixApiLightInfoSphereEXT`: `56 B` (`position @ +8`, `radius @ +20`, `shaping_hasvalue @ +24`, `shaping_direction @ +28`, `shaping_cone_angle_degrees @ +40`, `volumetric_radiance_scale @ +52`)
- `RemixApiLightInfoDistantEXT`: `28 B`
- `RemixApiColorGradeEXT`: `76 B` (`s_type == 0x4E560004`, `version == 1 @ +8`, `matrix[9] @ +12`, `balance[3] @ +48`, `saturation @ +60`, `shoulder @ +72`)
- `RemixApiCameraInfo`: `140 B` (`view @ +12`, `projection @ +76`)
- `RemixApiCameraInfoParameterizedEXT`: `72 B`
- `RemixApiCameraInfoFrameEventsEXT`: `24 B`

### 1.4 Compatibility Impact on User USD PBR Mods (`rtx-remix/mods/`)

Because the 32-bit v2.0.0 bridge **drops `AssetKeyEXT` on both `CreateMaterial` and `CreateMesh`**:
1. Any material or mesh submitted through `CreateMaterial` / `CreateMesh` in Phase 2 **cannot** yet attach a custom `AssetKeyEXT` string alias over the current 32-bit bridge.
2. Instead, Remix identifies API meshes/materials by `mesh.hash` / `material.hash` (`0x...`) matching `/RootNode/meshes/mesh_<HASH>` and `/RootNode/Looks/mat_<HASH>` (or D3D9 texture hash when texture is bound).
3. **Consequence for Phase 2:**
   - Do **not** migrate static Manhattan geometry that relies on existing `rtx-remix/mods/` USD texture/mesh hash replacements until EITHER (a) `CreateMaterial` passes the exact existing D3D9 texture/material hash so USD overrides bind 1:1, OR (b) Remix Plus v2.x bridges `AssetKeyEXT` + `Retained Instances` + `RequestVramCompaction` to 32-bit `d3d9.dll`.
   - Meanwhile, **`V24-WATER` (~10 draws/frame)** uses a single synthetic material key (`0x3D53DA886D93E7A8`, `prototype_rtx_water/mod.usda`) and is 100% safe as the first Phase 2 geometric API pilot!

---

## 2. Engine Lights & `V39-LIGHT-PREP` Root Cause (Implemented in V58)

### 2.1 Why `PreservedLights` Dropped to `0` in V57.1

- In `LightingManager::SetLightingMode` (`D331` `0x717930`), when deferred/shadowed lighting is active (`[LightingManager + 0x34] != 0`, standard PC High/Medium settings), any requested `mode = 1` is upgraded to **`mode = 3` (deferred)**.
- `LightPrepCaller` (`18E4` `0x745630` / `D331` `0x76E440`) early-returns if `mode != 1 && mode != 2`. Thus `prep_a` (`0x744D50`/`0x76DB60`) and `prep_b` (`0x745250`/`0x76E060`) never execute in deferred mode, causing `V39-LIGHT-PREP tested=0` and `PreservedLights=0`.
- **`LightingManager::CollectFrameLights`** (`18E4` `0x6F6710` / `D331` `0x718B30`) runs unconditionally EVERY frame in ALL lighting modes (`0/1/2/3`) and builds the complete unculled 360° `pure3d::Light*` vector at `[LightingManager + 0x04 .. +0x08]`.

### 2.2 Coexistence with `rtx.lightConverter` & `rtx.lightSampling`

- Current `rtx.conf` already uses `rtx.lightSampling.mode = 3` (Auto / LightBVH) with `rtx.lightSampling.autoLightCountThreshold = 150` and `rtx.lightConverter` (11 emissive texture hashes for streetlamp globes/fixtures).
- With `ApiLightsEnabled=1` and `ApiLightsSuppressNativePointPass=1`:
  - Native D3D9 additive light volume passes (`RasterPass::AdditiveLight`) are cleanly skipped when API lights are active, preventing double point/spot lighting.
  - Emissive streetlamp bulb meshes converted via `rtx.lightConverter` provide close-range fixture glow while direct API lights provide physical long-range illumination, spot cones, and 360° behind-camera reflections. If a specific streetlamp looks over-bright when combined with its `rtx.lightConverter` texture hash, either tune `ApiPointLightIntensityScale` in `prototype_rtx.ini` (F9 hot-reload) or remove that specific lamp globe hash from `rtx.lightConverter` in `rtx.conf`.

---

## 3. Manhattan Static Geometry (`pure3d::Mesh`) Reconnaissance

Disassembly of `prototypeenginef.dll` identified the exact static geometry submission path:

| Component | `D331` RVA | Notes / Layout |
|---|---:|---|
| `pure3d::Mesh` vtable | `0xE58AA4` (`0x10E58AA4`) | Static world chunks, buildings, roads, props |
| `pure3d::Mesh::Render` | `0x707280` (`0x10707280`) | Packages material/shader `[this + 0x18]`, prim count `[this + 0x1C]`, VB stream array `[this + 0x20]`, IB `[this + 0x24]` |
| Low-level indexed submit | `0x611C30` (`0x10611C30`) | Feeds PDDI D3D9 device singleton `[0x1127F354]` vtable `+0x04` |
| Static city streaming | Pure3D `Cell` / `Region` chunks | Streamed asynchronously by Manhattan grid cells; world transforms sit on parent `SceneNode` matrices uploaded to VS constants `c4..c7` (World) and `c0..c3` (WVP). |

### Vertex / Index Format & Phase 2 Blockers
- Static Manhattan buildings and roads use **multi-stream vertex buffers** (e.g. `ps=5AA647C36853F701 / vs=0A908EEDF105F1D6`: Stream 0 `stride=48` `[POS FLOAT4, NORM FLOAT4, TC7 FLOAT4]` + Stream 1 `stride=12` `[COLOR0 UBYTE4N, TEXCOORD0 FLOAT2]`), with 16-bit indexed `TRIANGLELIST` / `TRIANGLESTRIP` batches.
- **Why static world migration belongs in Phase 2 (after bridge upgrade or careful hash mapping):**
  1. `Retained Instances` (`CreateRetainedInstances` / `UpdateRetainedInstances`) is **not bridged to 32-bit**, meaning submitting ~1,500 static meshes per frame via `DrawInstance` would require ~1,500 IPC calls/frame (whereas retained mode is 1 call/frame).
  2. `AssetKeyEXT` is dropped on 32-bit `CreateMesh`/`CreateMaterial`, risking breakage of user USD PBR mods in `rtx-remix/mods/` unless hashes match D3D9 texture hashes verbatim.
  3. `RequestVramCompaction` is `NULL` on 32-bit; Manhattan streaming unloads/loads cells continuously, requiring explicit `DestroyMesh` LRU eviction tracking tied to `pure3d::Mesh::~Mesh`.

---

## 4. Phase 2 Pilot Plan: `V24-WATER` (~10 Draw Calls/Frame)

Water is the ideal first geometric API pilot under the reserved `ApiWaterEnabled` toggle:

- **Verified shader pairs** (`shaders/shader_fixes.rs:362`):
  - `(ps = A144955438BF455D, vs = 5EFC09D442557467)`
  - `(ps = 32D4BFB769F6C4BC, vs = 472411AEA125B1C0)`
- **Volume:** Only ~8–12 draws/frame (negligible IPC cost even without `Retained Instances`).
- **Material identity:** Single canonical texture hash `0x3D53DA886D93E7A8` (`rtx.animatedWaterTextures`, `rtx-remix/mods/prototype_rtx_water/mod.usda`).
- **Implementation steps for Phase 2.1 (`ApiWaterEnabled=1`):**
  1. Intercept matched water draws in `MaterialDrawScope` / `hooks.rs`, mirror the VB/IB slice once keyed by `(vb_ptr, ib_ptr, base_vertex, start_index, prim_count, vb_version)`.
  2. Convert vertex positions + normals + UV0 into `remixapi_HardcodedVertex` and call `CreateMesh` (cached handle per water tile, evicted on `Reset` or unused > 120 frames).
  3. Create one persistent `TranslucentEXT` water material via `CreateMaterial` referencing `water_material_key.dds` (matching `0x3D53DA886D93E7A8` so `prototype_rtx_water/mod.usda` applies automatically).
  4. Submit via `DrawInstance` with `category_flags = REMIXAPI_INSTANCE_CATEGORY_BIT_ANIMATED_WATER` (`1 << 7`) and the verified `matrices.world` 3×4 transform, then skip the D3D9 draw (`self.skip_draw = true`).
  5. Keep `ApiWaterEnabled=0` as instant D3D9 fallback.

---

## 5. Dynamic Skinning (`GpuSkin`) & Expensive Shader Migration Analysis

### 5.1 Skeletal Skinning (`pure3d::GpuSkin`)
- **Binary location (`D331`):** vtable `0xE5CFA0` (`0x10E5CFA0`), render submission at `0x72DF10` (`0x1072DF10`) -> `0x611DC0` -> PDDI `[0x1127F354]` vtable `+0x08`.
- **32-bit Bridge Support:** **CONFIRMED!** `DrawInstance` (`RVA 0x658B0`) explicitly serializes and forwards `remixapi_InstanceInfoBoneTransformsEXT` (`sType = 14`, up to 256 `remixapi_Transform` 3×4 bone matrices).
- **Opportunity:** Alex Mercer, NPCs, and Infected currently go through D3D9 fixed-function software/shader skinning paths that trigger remix vertex hash churn. In Phase 2.2, passing the bind-pose `pure3d::GpuSkin` mesh once via `CreateMesh` (with blend weights/indices) + per-frame bone palette from `GpuSkin` via `BoneTransformsEXT` will stabilize character geometry hashes, fix temporal motion vectors on Alex, and cut CPU vertex-range guard overhead on dynamic characters.

### 5.2 Vehicle Paint (`ps=2DA45388621A67BD` / `vs=80FB470E19F6F433`)
- **Current V57 path:** Reads paint tint from PS `c35` and CPU-bakes DXT base+mask+palette textures (`vehicle_paint.rs`).
- **32-bit Bridge Support:** `CreateMaterial` forwards `OpaqueEXT` (`albedoConstant`, `roughnessConstant`, `metallicConstant`, `albedoTexture`), **HOWEVER `MaterialOverrideEXT (sType=32)` is DROPPED by 32-bit `DrawInstance`!**
- **Consequence:** Because `MaterialOverrideEXT` is unavailable on the 32-bit bridge, migrating vehicle paint to API materials requires creating one cached `MaterialHandle` per quantized paint color (e.g. 64–128 quantized RGB slots) and binding the mesh with that material (or creating lightweight mesh aliases per material). Still much cheaper than CPU DXT baking once vehicles are submitted via `CreateMesh` + `DrawInstance`.

### 5.3 Facade Glow (`ps=60F8D2801374E3BB`)
- **Current V57 path:** CPU-bakes 8×8 512px emissive masks (`facade_glow.rs`) and emits a second additive/emissive overlay draw pass per building.
- **32-bit Bridge Support:** `CreateMaterial` (`OpaqueEXT`) natively supports `emissiveColorConstant`, `emissiveIntensity`, and `emissiveColorTexture` in a **single pass** (no extra draw call!).
- **Consequence:** Once building meshes move to `CreateMesh` + `DrawInstance`, facade glow can attach directly to `OpaqueEXT.emissiveColorTexture` + `emissiveIntensity`, eliminating the entire extra geometry overlay pass!

---

## 6. Diagnosis of `V57-VERTEX-RANGE` `submitAndWait` Overhead (0.8–1.0 ms -> 2.6–5.0 ms)

> **Note:** No changes were made to `vertex_range_policy.rs` or `vertex_range_guard.rs` in V58 per spec.

### 6.1 Exact Root Cause (Code-Verified)
In `bridge/hooks.rs:1006-1035`:
1. `VertexRangeGuard::prepare_indexed(...)` executes **between `performance.mark(DrawPhase::Material)` and `performance.mark(DrawPhase::Submit)`**, so 100% of its CPU cost is billed directly to `submitAndWait`.
2. In `bridge/vertex_range_guard.rs:1466-1525`, on **every single indexed draw** (~430–1,000 draws/frame, ~129,215 draws per 300 frames) — even when `VertexRangeCheck::Pass` (`fastPass`) succeeds — `prepare_indexed` performs:
   - `dev_get_vertex_declaration(dev, ...)` (COM `AddRef`/`Release` + `SrwLock` `DECL_CACHE` lookup)
   - `dev_get_texture_stage_state(dev, 0, D3DTSS_TEXCOORDINDEX, ...)`
   - `dev_get_indices(dev, ...)` (COM `AddRef`/`Release` + `SrwLock` `IB_CACHE` HashMap lookup)
   - `dev_get_stream_source(dev, s, ...)` for every active stream (COM `AddRef`/`Release` + `SrwLock` `VB_CACHE` HashMap lookup)
3. That equals **5–6 D3D9 COM/bridge state queries + 3–4 `SrwLock`/HashMap lookups × 430–1,000 draws/frame** = **+2.0–4.0 ms/frame** pure CPU overhead!

### 6.2 V58.1 Recommendation: Validation Cache FIRST vs Static API Migration

| Option | Expected Gain | Risk to USD Mods | Effort |
|---|---:|---|---|
| **A. V58.1 `(decl, ib, vb0..n, range)` Validation Cache + Shadow Binding State** | **-2.0 to -3.8 ms/frame** (restores `submitAndWait` back to ~0.9–1.2 ms!) | **Zero** (100% preserves D3D9 hashes & USD PBR) | Low (~200 LOC in `vertex_range_guard.rs`) |
| **B. Full Static World Migration to Remix API** | High long-term, **blocked on 32-bit bridge** (`Retained Instances` & `AssetKeyEXT` absent) | **High** until `AssetKeyEXT` is bridged | Very High |

**Verdict:** Implement **Option A in V58.1 immediately**:
- Hook `SetVertexDeclaration`, `SetIndices`, `SetStreamSource` (zero COM `AddRef`/`Release`, just atomic/TLS current-bound pointer + offset + stride + buffer `version` counter bumped on `Lock(DISCARD/write)`!).
- Add a direct-mapped 2048-entry TLS `FAST_PASS_CACHE` keyed by `(decl_ptr, tci0, ib_ptr, ib_ver, vb0_ptr, vb0_ver, vb1_ptr, vb1_ver, base_vertex, min_vertex, num_vertices, start_index, prim_count)`.
- Static buildings/roads repeat identical `(decl, IB, VB, range)` tuples across every single frame -> **>95% cache hit rate**, cutting `prepare_indexed` from ~6 D3D9 COM calls + 3 locks down to a single ~15 ns hash lookup, saving **2–4 ms/frame immediately** while Phase 2 begins safely with `V24-WATER`!
