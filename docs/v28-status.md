> Historical version-specific report; see the [current documentation index](INDEX.ru.md).

# v28 — smoke colour source and atlas blend equation

2026-09-28. Gameplay appearance remains unverified. The latest eight F8
captures show v27 paths executing successfully, without resolving the user's
missing effects. Successful setup counters alone are not visual validation.

## Evidence

The installed runtime source (sambow23/dxvk-remix-gmod, commit 1e826817,
src/d3d9/d3d9_rtx_utils.cpp, setLegacyMaterialState) chooses diffuse colour
from the input declaration before prepareVertexCapture assigns VS COLOR0.
The exact FC631B227FDDF45E / 5BD61BB06A9AF760 smoke pair has POSITION
FLOAT4 at 0 and NORMAL FLOAT3 at 16, with no input colour. v27 emitted colour
from its VS but did not advertise it to the material.

The DC2F77B92AA081C8 / 69EC92ACE408E2FA atlas pair occurs in all four
transformation captures. The original PS multiplies texture RGB by texture
alpha and VS RGB, using ONE / INVSRCALPHA. v27's SRCALPHA substitution also
multiplied RGB by VS alpha. This changes the equation and extinguishes
additive colour when vertex alpha is zero. The capture does not contain
actual vertex bytes, so zero alpha in the user's specific particles remains
an inference, not an observed fact.

The captured 4096x4096 E0289E1A97E77F06 DDS contains smoke, flames and red/white
transformation lines. Its corresponding replacement still contains those
images. Matching the live texture pointer to this hash is not yet proven.
The converter therefore uses the actual bound managed texture, not that
filename or an assumed hash.

## Changes

Smoke: validate the exact original declaration and temporarily expose
POSITION FLOAT3, COLOR0 D3DCOLOR in the unused position.w bytes, then NORMAL
at its original offset. The replacement VS ignores the placeholder colour
and emits the calculated colour/opacity. Remix can now select captured
COLOR0. Vertex buffer, stride and geometry are unchanged. The declaration
is restored alongside all previous saved state, including failure paths.
Other declarations fail closed to the previous fallback. The existing
per-vertex approximation of volume noise is still a limitation.

Atlas: only the two existing AtlasFirstFrame shader pairs can request a
premultiplied material. Managed, non-dynamic BC2/BC3 textures up to 4096
are converted in chunks of at most 4096 blocks per game frame. All mip
levels and alpha bits are retained; opaque blocks remain byte-identical.
Partially transparent RGB blocks are refitted, introducing BC colour
quantization. sRGB sampling is handled by multiplying in linear space.
Once ready, use the prepared material and preserve original ONE blending
and vertex alpha. Until ready or on failure, keep the v27 approximation.
No GPU readback or DEFAULT resource locking is involved.

The cache has two slots, at most 32 MiB compressed output payload (this is
not a bound on total driver/process memory), retained source identities,
and eviction only after 600 unused frames. Reset releases all resources.
Like the existing paint cache, this targets static managed assets; live
in-place atlas rewrites are not currently tracked. An existing Remix
replacement/category assigned to the source texture hash does not transfer
automatically to the new generated hash. No global Remix setting changes.
Frame interpolation and soft depth fading remain approximations.

Compatibility/CapturePremultipliedAtlas=0 restores the previous atlas path.
Compatibility/CaptureVolumeSmoke=0 disables volume conversion.
F8 ATLAS_MATERIAL records readiness and actual source/destination blend;
the log records V28-ATLAS begin/ready and V28-SMOKE conversion counts.

## Verification

Nine x86 CTests and one x64 test pass. Native D3D9 hardware tests cover smoke
output, material colour semantics, declaration/state restoration, rejected
parameters, atlas mip tails, unchanged state during conversion and additive
RGB with zero vertex alpha. The prepared particle gives RGB (85,80,85),
against the reference PS equation (85,85,85), within the allowed 8/255 BC
colour tolerance. The previous straight-alpha equation would output black.

The actual captured 4096 atlas prepares in 349 chunks: total 408 ms,
median 1.13 ms, max 1.52 ms on native D3D9. These figures do not measure
Remix bridge overhead or in-game FPS. It needs roughly 350 frames containing
eligible draws; allow 15–20 seconds near effects before testing.
See out/v28/build.log and out/v28/hardware-test.log.

## Still unresolved

Bus flicker is visible in the video. The bus body shader does not appear in
these eight new F8 samples; no new bus fix is claimed. Extended whip,
culling and other missing effects are also not claimed fixed by v28.
The installation changes only prototype_rtx.asi and preserves existing
configuration, sun, sky, PBR and Remix assets. Visual results require a game
test; native driver tests do not substitute for Remix validation.

## Installed

Installed into D:/Steam/steamapps/common/Prototype with the game closed.
ASI SHA-256: E2C9BC74D7723BA58A790730C1EFEC35B50FAF6CD07FCF2F7999CF4A7A69A5E2.
The actual previous v27 ASI was backed up and its checksum verified.
INI, rtx.conf and bridge.conf checksums are unchanged. Rollback validation
passed. See out/v28/install-verification.json and the package's
restore-previous.cmd. Remix gameplay remains to be tested.
