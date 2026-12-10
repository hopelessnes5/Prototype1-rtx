> Historical version-specific report; see the [current documentation index](INDEX.ru.md).

# v25 — sprite output colour and bus evidence

2026-09-27. The user reports no visual improvement in v24.1. The entire bus
body flickers, not just glass or advertising panels. Do not call this a bus fix.

## New evidence

Game capture root: `D:/Steam/steamapps/common/Prototype/prototype_rtx_capture`.
Six captures: `capture_20260927_012339_597` (burning car), `012407_343`,
`012427_037`, `012440_173` (transformations), `012533_032`, `012549_970` (bus).
The abbreviated names share the `capture_20260927_` prefix.

- Bus PS AD1D07A9D5D14821 / VS C54256E377F18198 remains baked throughout the
  two bus captures. BUS_TRACE shows the same generated texture, three sources,
  tint (.35,.35,.35) and UV0. Cache switching is not supported by this evidence.
  This does not prove what Remix ultimately displays. The captured body uses a
  managed WRITEONLY VB/IB; do not lock those READONLY or read back DEFAULT buffers.
- Previous fire PS 2075EF9EC6AB975A runs the new route, but the inspected draws
  have VC6.x=0. Its VS multiplies RGB by that value. It is not evidence that the
  visible missing fire was covered by v24.1.
- PS DC2F77B92AA081C8 / VS 69EC92ACE408E2FA is another captured atlas particle
  pass (128 triangles at the burning car). Its VS outputs colour/opacity at
  COLOR0 and first-frame UV at TEXCOORD0. The previous FFP fix did not cover it.
- Hero PS 5AA647C36853F701 has consume b0 active in transformation captures;
  reconstructing its procedural body material remains separate work.

Runtime log says `remix-main+1e826817`. Source obtained at that commit:
https://github.com/sambow23/dxvk-remix-gmod/blob/1e826817/src/d3d9/d3d9_rtx.cpp
Local copies: `out/v25/evidence/runtime-*.cpp`.
`prepareVertexCapture` captures VS COLOR0 only with PS=null. Input colour is
disabled by ignoreAllVertexColorBakedLighting=True; keep that setting because
enabling it globally previously made the city black. The compiler declares
resource slots in emitDclSampler; the retained sampler0 declaration was not
shown to be the cause of this bus defect.

## Changes

- Four exact sprite PS/VS pairs can expose VS output colour via an FFP pixel
  stage. Keep original VS and UV0. Disable stage1 only for that draw. Restore
  PS, blend and texture-stage state on scope exit; failed setup restores its
  intermediate writes. Reuse the existing per-draw lighting/texture scope.
- 2F8F7DD0F37D6005: straight-alpha texture*colour; 8EFEA3C6DEF7F748:
  RGB-only additive. Both require their verified blend/depth state.
- DC2F77B92AA081C8 and 5778B3E951E5F1E4: first atlas frame, straight-alpha
  approximation. No two-frame interpolation, shader fog/scattering or soft
  depth intersection; opacity weighting differs from original premultiplication.
  This is not a complete reproduction of every particle or transformation.
- Compatibility/CaptureSpriteVertexColor=0 (F9 reload) disables the new path.
  Existing CaptureFireVertexColor remains independent. Default is enabled.
- F8 reserves generated-material space for the bus. BUS_GEOMETRY includes
  draw range, stream binding and cached source FNV / generated top-mip XXH3.
  These hashes are computed during normal baking, with no extra readback.
  One DDS/frame, four generated DDS/capture and the total dump cap remain.

## Validation and limits

All seven x86 tests and the x64 helper test pass. New tests reject unknown
shader linkage, opaque/depth-writing and subtractive variants; captured VS
semantics confirm TEXCOORD0 and COLOR0 exist in the exact new programs.
14 shader fixtures pass from the fire capture, 10 from transformation;
metadata checks pass on 160 shaders; camera check recovers 317 draws.
There is no automated gameplay visual verification. Bus rendering, full consume
effect, missing offscreen effects, culling and window emission are not claimed
fixed. The new sprite path still needs the user's gameplay test.

Package updates only the ASI with a checksum and recoverable previous ASI.
Remix configs, bridge.conf, INI, sky/sun and replacement assets are preserved.

Installed ASI SHA256: 4D47A18AB3AA8DC4EAEEB55E8A208DC02D61F9393F13A205A66B15315F94985B.
Installation verified; all four config SHA256 values unchanged.
Backup preserves the ASI actually found at installation (F1DE5648557C17B655CE682599CFCA2692D6152228150DA73FFEAE535F78413A), not necessarily v24.1.
The last game log already contains a preliminary v25 startup and nonzero new sprite counters, but no new F8 captures and no visual result from the user. Counters alone do not prove a visible fix.

