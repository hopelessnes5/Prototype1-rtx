> **Research reference:** observations and proposals below concern the binaries and tests discussed here. Compare with [current source-based documentation](INDEX.ru.md); the current implementation and runtime behavior may differ.

# Prototype (2009) — Titanium / Pure3D Engine Reverse-Engineering & RTX Remix Notes

This document summarizes verified binary layouts, render pipeline quirks, shader hashes, memory structures, and open technical challenges discovered while building **Prototype RTX Compatibility Mod (v60.1)** for **NVIDIA RTX Remix Plus 2.0+ (Remix API 1.0.0)**.

It is intended for RTX Remix developers, DXVK-Remix contributors, and reverse engineers working on *Prototype* (2009) or other Radical Entertainment Pure3D / Titanium Direct3D 9 titles.

---

## 1. Verified Binary Fingerprints & Engine RVA Map

Engine hooks resolve masked byte signatures in the executable sections of the loaded `prototypeenginef.dll` before MinHook patches code. Each signature must identify one site, and the five relative calls used for visibility must point to their resolved functions. Camera, visibility and frame lights are enabled independently when their required sites resolve. The hashes and RVAs below identify reference binaries used to verify the patterns. Run the `live_engine_hook_signatures` device test with `PROTOTYPE_ENGINE_TEST_DLL` set to the DLL path to check a mapped image.

### Verified `prototypeenginef.dll` Builds

| Label | SHA-256 |
|---|---|
| **`18E4`** (Steam / PrototypeFix) | `18E4219525509CCB2E5F0D81D4BCA2CC41C113F9D261CC6DCC8937CE2E56A84B` |
| **`D331`** (Retail / Alternate) | `D331BE205BDDE99897952EE88261AB7E63C5C65E36A4660E2A367886A3537071` |

### Verified Engine RVAs (`prototypeenginef.dll`)

| Symbol / Role | `18E4` RVA | `D331` RVA | Calling Convention / Notes |
|---|---:|---:|---|
| Main View Renderer (`render_main_view`) | `0x73BA80` | `0x754D50` | `__stdcall (context*, flag)` — publishes main camera (`V51-MAIN-VIEW`) |
| Main Renderer Call Site (guard check) | `0x73BB6A` | `0x754E3A` | `call` instruction byte-checked before hooking |
| Frustum Visibility Task (`TestVisibility`) | `0x705E50` | `0x7283A0` | `__cdecl (a*, b*)` |
| Occlusion Test (`TestOcclusion`) | `0x706450` | `0x7289F0` | `__thiscall` |
| Sphere Test (`TestSphere`) | `0x6BC790` | `0x6DCD70` | `__thiscall` via C `__fastcall` trampoline + `_ReturnAddress()` |
| Light-Prep Call Sites A / B | `0x744DDF` / `0x7452FA` | `0x76DBEF` / `0x76E10A` | Used with `_ReturnAddress()` to distinguish light-prep vs main renderer |
| Create Visibility (`CreateVisibility`) | `0x706250` | `0x7287D0` | `__thiscall` via C `__fastcall` trampoline + `_ReturnAddress()` |
| Renderer Create Call Sites A / B | `0x73ECE3` / `0x789BF3` | `0x767AF3` / `0x7B0F63` | Caller verification for main renderer visibility tasks |
| Create Combined Visibility | `0x706890` | `0x728E30` | `__thiscall` via C `__fastcall` trampoline + `_ReturnAddress()` |
| `LightingManager::CollectFrameLights` | `0x6F6710` | `0x718B30` | `__thiscall (this, render_ctx)` via C `__fastcall` trampoline |

### x86 ABI & SEH Trampoline Layer (`crates/prototype_rtx/csrc/seh_guard.c`)

Because Rust on `i686-pc-windows-msvc` does not expose MSVC `__try / __except` or intrinsic `_ReturnAddress()` cleanly alongside x86 `__thiscall` stack cleanup:
- `proto_seh_try` wraps memory reads in native MSVC SEH (`__try / __except`) so invalid/transient pointers during loading screens never crash the process.
- Four `__declspec(noinline) __fastcall` C trampolines (`proto_hook_lighting_sphere`, `proto_hook_create_visibility`, `proto_hook_create_combined_visibility`, `proto_hook_collect_frame_lights`) accept `ECX = this` + ignored `EDX`, capture `(uintptr_t)_ReturnAddress()`, and forward cleanly to `__cdecl` Rust handlers while preserving exact `ret N` stack discipline.

### Verified Remix Plus Bridge & Server Fingerprints

| Binary | Build | SHA-256 |
|---|---|---|
| 32-bit `d3d9.dll` (client bridge) | Remix Plus v1 | `2A0CA687B07DFADD2F91D8ED433A673ED671022FB4A400AEC44179FFA1888CAC` |
| 32-bit `d3d9.dll` (client bridge) | Remix Plus v2.0.0 (`1,013,248 B`) | `DE1A57DC85B4546177F41FECE3A0A248B935CC26F0E31CDCD20FA1853815B4EC` |
| 64-bit `.trex/d3d9.dll` (server) | Remix Plus v1 | `5A9A75D2962BABA0FAF963DDDBB587437E698744F0EEEE2140D92310225FFA39` |
| 64-bit `.trex/d3d9.dll` (server) | Remix Plus v2.0.0 | `BB2F2753CC520E66A45D82AA2D5C2433B5CD5C80F1237178D2E36215220467F1` |

*(Unknown future Remix Plus v2.x builds are accepted via export-signature fallback checking `remixapi_InitializeLibrary` + bridge exports and `ptr_in_module()` validation.)*

---

## 2. Frame Render Pipeline & Direct3D 9 Quirks

*Prototype*'s PC renderer submits world geometry through a multi-pass D3D9 programmable shader pipeline with several non-obvious quirks that directly impact RTX Remix:

1. **Native Shadow Maps:**
   - Rendered into a `2048×2048` render target (`D3DFMT_A8B8G8R8` or `FOURCC('NULL')`) split into four `1024×1024` quadrant viewports (`x ∈ {0, 1024}, y ∈ {0, 1024}`) with `COLORWRITEENABLE = 0` and `ZWRITEENABLE != 0`.
   - Under ray tracing, native shadow-map geometry passes are redundant and skipped (`NativeShadowOptimization=1`).

2. **Depth Prepass (`zfill`):**
   - Before main opaque shading, the engine runs a depth-only `zfill` prepass (`EF278C5B532B80E4 / 8B5F0F54DF022C14` on `18E4`, `C3F63CFF91FCFBAF / 7CB905B2EEEF8C88` on `D331` due to embedded `DBUG` comments, plus `CBCEF46BB22A3D94` variants).
   - **Critical consequence for main opaque passes:** Because depth is already populated by `zfill`, main opaque city buildings and streets render with **`ZENABLE = TRUE`, `ZWRITEENABLE = 0`, and `ZFUNC = D3DCMP_EQUAL` (or `LESSEQUAL` / `LESS`)**. Any filter that treats `ZWRITEENABLE == 0` as "transparent/sky" will mistakenly reject the entire city!

3. **Skydome & Distant Horizon Backdrop:**
   - Skydome (`1559FD7CEBA2424E / 7213F080B72508C8`) binds the sky/cloud texture on **Sampler 1** and renders with a non-scene sky projection/depth state (`ZENABLE == FALSE` or `ZWRITE == 0` with non-opaque `ZFUNC`).
   - Horizon backdrop (`8F297D9055937476 / 780059C2ECAF5BBE`) likewise uses programmable UVs and must stay excluded from FFP stripping (`is_sky_or_backdrop_material`).

4. **Deferred / Additive Lighting (`LightingMode == 3`):**
   - PC *Prototype* runs deferred/additive light passes (`72F5EA366B1A4A7D / FDC52BE6B3BE23B5`, `ONE + ONE`, `ZWRITE = 0`).
   - When direct Remix API lights are active (`ApiLightsEnabled=1`), this native additive pass is suppressed (`ApiLightsSuppressNativePointPass=1`) so streets and buildings are not double-lit.

5. **Special Shader-Packed Materials:**
   - **Emissive Windows (`1B6A87832A526035 / 67035272E57C73C5`):** Original PS computes emissive glow via `enable * global * material` constants. `window_glow.rs` routes it through a minimal assembled `vs_3_0` shader that multiplies `COLOR0` (`v2`) by `c250.x` into `o2`, allowing Remix to capture emissive intensity directly.
   - **Baked Vehicle Paint & Solid Vehicle Parts:** Four verified PS/VS paint pairs (`2DA45388621A67BD`, `D4D7A6DAD9C5BAE3`, `0A3F5D80DDEE8315`, `AD1D07A9D5D14821` reading paint constants from `c35` / `c47`) combine base, mask, and palette textures in-shader. `vehicle_paint.rs` decodes `DXT1/3/5` sources on CPU, bakes a cached `A8R8G8B8` albedo texture with stable hash, and binds it on Stage 0 (`vehicle_pbr.rs` emits matching PBR overrides).
   - **Soft Particles & Fire:** Verified additive/alpha sprite pairs (`2075EF9EC6AB975A / 4BC8BC9BF3F4BF99` fire, `949E8C98528D9AD4 / 634C73BF0907833E` depth-disabled sprites, `DC2F77B92AA081C8`, `2F8F7DD0F37D6005`, `8EFEA3C6DEF7F748`, `5778B3E951E5F1E4`) lose shader depth fade in Remix; `texture_bridge.rs` routes vertex color and first-frame atlas UVs cleanly.

6. **IPC Bottleneck — `IDirect3DQuery9::GetData` Spin-Wait Storm:**
   - Prototype polls `IDirect3DQuery9::GetData` in a tight spin-loop (~70,000–87,000 calls/frame over the 32-bit Remix bridge, burning ~15–18 ms client CPU + ~6 ms server CPU).
   - `[Performance] ThrottleQueryGetData=1` throttles redundant query polls to `< 100`/frame.

7. **Remix Plus v2 `vertexRange` Validation (`VertexRangeGuard`):**
   - Remix Plus v2.0.0 removed `rtx.validateCPUIndexData` and unconditionally validates that **every** RTX-checked `D3DVERTEXELEMENT9` (including `COLOR0`) fits within its bound vertex buffer for `[minIndex, maxIndex]`.
   - Several Prototype road segments, distant city blocks, and parked vehicles bind undersized secondary streams (`COLOR0`) or slightly out-of-range indices, causing Remix v2 to silently kick them to `rasterFallback` (making them vanish from the RT scene).
   - `bridge/vertex_range_guard.rs` mirrors Remix v2's exact check on an O(1) lock-free fast path (`FastPassCache`) and repairs only failing draws with RAII state restoration:
     1. `COLOR0`-only failure → swap cached `COLOR0`-stripped `VertexDeclaration`;
     2. Short secondary stream (`stream > 0`) → swap cached zero-padded `D3DPOOL_MANAGED` shadow VB;
     3. Out-of-range indices / short Stream 0 → swap cached sanitized `D3DPOOL_MANAGED` IB keeping all valid triangles with original winding;
     4. Non-indexed `DrawPrimitive` overflow → clamp `prim_count` to Stream 0 capacity.

---

## 3. Verified Engine Memory Layouts

### Main Renderer Camera (`crates/prototype_rtx/src/engine/main_camera.rs`)

Captured inside `render_main_view(context: *mut c_void, flag: u8)`:

```text
context (ptr array):
  data = (*(context + 0x08) != NULL) ? *(context + 0x08) : *(context + 0x04)

data (camera view struct):
  +0x10  u8           validity_flag (must be 0 for valid main perspective view)
  +0x20  f32          near_z
  +0x24  f32          far_z
  +0x30  f32          proj_x_num   (sx = |+0x30 / +0x34|)
  +0x34  f32          proj_x_den
  +0x40  f32          proj_y_num   (sy = |+0x40 / +0x44|, fov_y = 2 * atan(1 / sy))
  +0x44  f32          proj_y_den
  +0x50  f32[4][4]    row-major View matrix (first 3 columns orthonormal; row 3 = translation)
```

Eye world position is recovered directly from the orthonormal View matrix (`eye = -R^T * t`, `forward = [v[0][2], v[1][2], v[2][2]]`) and immediately published to visibility worker threads.

### `LightingManager` & `pure3d::Light` (`crates/prototype_rtx/src/engine/lights.rs`)

Captured inside `LightingManager::CollectFrameLights` (identical layout on both `18E4` and `D331`):

```text
LightingManager (ECX):
  +0x00  u32                       lighting_mode (0/1/2/3; PC Deferred = 3)
  +0x04  *const *const Light       all_lights.begin
  +0x08  *const *const Light       all_lights.end
  +0x14  *const *const Light       active_lights.begin (spot + directional/ambient + point)
  +0x18  *const *const Light       active_lights.end
  +0x24  *const *const Light       sorted_point_lights.begin (distance-sorted)
  +0x28  *const *const Light       sorted_point_lights.end

pure3d::Light (min 0x194 core bytes, validated under SEH):
  +0x04  u32         object_id
  +0x08  *const u8   name_obj (optional; u32 name_hash at [name_obj + 0x04])
  +0xC8  [f32; 3]    color_rgb
  +0xD4  f32         intensity
  +0xD8  [f32; 3]    world position (Y-up meters, identical space to V51-MAIN-VIEW eye)
  +0xE4  [f32; 3]    world forward direction (FROM light TOWARD lit surface)
  +0xF0  [f32; 3]    world up vector
  +0xFC  [f32; 3]    world right vector (lateral axis used to split single car beam into L/R headlights)
  +0x108 u32         atten_type (0 = unattenuated, nonzero = finite range)
  +0x10C f32         range_start
  +0x110 f32         range_end (outer falloff radius in meters)
  +0x120 f32         inner_cone_full_angle_rad (half_inner = val * 0.5)
  +0x124 f32         outer_cone_delta_rad      (half_outer = half_inner + val)
  +0x128 f32         softness / ambient factor
  +0x158 u8          enabled (!= 0 means active)
  +0x18C u32         light_type (1/2 = directional/ambient, 3 = Point, 4 = Spot)
  +0x210 *const u8   light_extra (optional polymorphic UserData*; f32 diffuse_mult at [extra + 0x0C])
```

---

## 4. Visibility Culling & Smart 360° (`engine/visibility.rs`)

*Prototype* builds per-frame object lists using multi-threaded frustum + occlusion visibility tasks (`CreateVisibility`, `CreateCombinedVisibility`, `TestVisibility`, `TestOcclusion`, `TestSphere`).

- Unmodified frustum culling drops all geometry behind the camera, causing ray-traced shadows, GI bounces, and wet-road/glass reflections of behind-camera buildings to vanish.
- Unbounded 360° submission (`Mode=3`) keeps everything but floods DXVK-Remix with 5,000+ draws/frame and thousands of tiny distant props.
- **Smart 360° (`Mode=4`)** inspects the caller return address to target only main-renderer tasks, keeps **100%** of the primary camera frustum, and selects behind-camera objects via:
  - 4 distance/bounding-radius tiers (`40 m / 150 m / 350 m` with hysteresis `0.15` to prevent popping);
  - Sun-direction-aware shadow-caster inclusion (reads live sun ray lock-free from `sun_bridge.rs`);
  - Dedicated preservation passes for reflections, lights, and emissive landmarks;
  - Offscreen `zfill` depth skip and rear-hemisphere particle culling.

---

## 5. Multi-Stream Static City Geometry & `StaticFfpBypass`

Most static Manhattan buildings and roads use a **two-stream `D3DPOOL_MANAGED` vertex layout**:
- **Stream 0:** `POSITION0 (FLOAT3)`, `NORMAL0`, `TEXCOORD0 (FLOAT2)`
- **Stream 1:** `COLOR0 (UBYTE4N)` (baked AO / vertex tint)

When submitted with programmable shaders bound, DXVK-Remix runs `rtx.useVertexCapture = True` (compute shader skinning/capture) on **every** draw, marking ~2,594 of ~2,645 instances as `not static` (`merged: 0 buckets`), triggering 1,700–2,670 individual `BLAS refit`s per frame and bottlenecking the Remix render thread at 65–87 ms/frame.

`[RemixApi] StaticFfpBypass=1` (`crates/prototype_rtx/src/policy/static_ffp_policy.rs`) resolves this at Stage 0:
1. Classifies draws with zero per-frame allocations: indexed, non-UP, `D3DPOOL_MANAGED`, buffers untouched by non-readonly `Lock` for `>= 30` frames, `POSITION0` `FLOAT3/4`, no `POSITIONT`, no `BLENDWEIGHT/BLENDINDICES`, no quantized normals, opaque (`ALPHABLENDENABLE == FALSE`), valid `World` + `WVP`, not sky/backdrop/non-scene/cubemap.
2. Temporarily binds `SetVertexShader(NULL)` + `SetPixelShader(NULL)` and sets Stage 0 `D3DTSS_COLOROP = D3DTOP_SELECTARG1 (D3DTA_TEXTURE)` (preventing Stream 1 `COLOR0` from darkening building albedo), restoring all states immediately after the draw.
3. Result: DXVK-Remix classifies city meshes as `static`, enables `merged BLAS`, keeps 100% identical D3D9 `mat_<HASH>` texture hashes for all USD PBR mods, and lifts GPU utilization significantly.

---

## 6. Cross-Process 32-bit ↔ 64-bit Sky Mode Protocol (`crates/sky_reader`)

Because `prototypef.exe` is 32-bit (`x86`) and Remix Plus's Vulkan server (`NvRemixBridge.exe` hosting `.trex/d3d9.dll`) is 64-bit:
- `prototype_rtx.asi` creates a 28-byte Windows file mapping (`Local\PrototypeRtxSun_<pid>_<tick>`):
  ```c
  struct SkyReaderState { // 28 bytes
      uint32_t magic;       // 0x19535950 ("PYS\x19")
      int32_t  sequence;    // atomic seqlock counter
      int32_t  client_tick; // heartbeat from game process
      uint32_t tick;        // heartbeat from sky_reader
      uint32_t status;      // 1 = live
      int32_t  sky_mode;    // 0 = Original Sky, 1 = NUMOS
      uint32_t server_pid;  // NvRemixBridge.exe PID
  };
  ```
- `prototype_sky_reader.exe` (`x86_64-pc-windows-msvc`, `+crt-static`) opens the matching server process strictly with `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE` (no injection, no remote writes) and reads `RtxOptions::skyMode`:
  - **Remix Plus v1:** RVA `0x10D020F8` (check bytes at `0x0027E3CC`: `83 3D 25 3D A8 10 01`)
  - **Remix Plus v2.0.0:** RVA `0x0DC339E8` (check bytes at `0x0048C379`: `83 3D 68 76 7A 0D 01`)
  - **Future v2.x builds:** read-only PE `.text` RIP-relative AOB scan fallback.

---

## 7. Open Technical Challenges & Next Steps (Contributor Roadmap)

If you want to contribute or experiment further on top of `v60.1`, these are the highest-impact open problems:

1. **Dual-Use Alpha Texture Atlases:**
   - *Prototype* reuses the exact same texture atlas across **alpha-tested foliage** (`ALPHATESTENABLE = 1`) and **opaque props** like rooftop water towers (`ALPHATESTENABLE = 0, ALPHABLENDENABLE = 0`). Because DXVK-Remix keys material/OMM classification partly by texture hash, opaque props sharing a foliage atlas can inherit translucency/cutout artifacts. Splitting dual-use atlases into an opaque-alpha (`A=255`) clone for opaque draws (keeping the original hash for foliage) is a clean avenue under active investigation.
2. **Dynamic Geometry `buildBLAS` / OMM Churn & Rare `VK_ERROR_DEVICE_LOST`:**
   - Under rapid destruction / heavy particle bursts, dynamic buffer re-uploads and Opacity Micromap rebuilds can occasionally trigger driver `PageFault` / `VK_ERROR_DEVICE_LOST` inside `buildBLAS`. Tighter dynamic VB/IB lifetime discipline and OMM churn reduction remain key stability targets.
3. **Phase 2 — Direct Remix API Static World & Water Submission:**
   - Even with Stage 0 `StaticFfpBypass`, `bridge64` still processes ~4,500–5,600 `DrawIndexedPrimitive` IPC calls/frame. Submitting persistent static city chunks and water meshes directly via `Remix API 1.0.0` (`CreateMesh` / `DrawInstance` / retained scene once exported on the 32-bit bridge) is reserved under `[RemixApi] ApiStaticWorldEnabled` and `ApiWaterEnabled` (see also [`docs/v58-static-mesh-api-plan.md`](v58-static-mesh-api-plan.md) and [`docs/v60-static-geometry-remix-api-audit-and-plan.md`](v60-static-geometry-remix-api-audit-and-plan.md)).
4. **Day/Night Lighting, Exposure & Distant Emissive Balance:**
   - Tuning `pure3d::Light` radiometric falloff curves, distant emissive facade LODs, and volumetric fog transmittance across all Manhattan weather/infection states.
