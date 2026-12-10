> Historical version-specific report; see the [current documentation index](INDEX.ru.md).

# v27 — volume smoke and isolated bus material

Prepared 2026-09-28. Gameplay result remains unverified.

## Why v26 did not visibly help

The latest game log confirms v26 loaded, but every V26-SPRITE
textureAlphaAdditive counter was zero. The targeted 949E/634C shader pair was
not observed during that session. The volume-smoke shader and known bus
material did execute. This explains why the previous change did not exercise
the user's test cases; it is not evidence that those defects were fixed.

Previous bus samples have stable source and baked texture bindings. The same
sampled index buffer has no competing world material. These sparse samples
do not establish a root cause for the bus flicker.

## Volume smoke

Only PS FC631B227FDDF45E / VS 5BD61BB06A9AF760, validated world draws,
straight alpha blending and disabled depth writes use the new path.
The original 3D noise texture is sampled in a replacement vertex shader.
Original position transform, noise movement, colour, LOD and fade constants
are used. Colour and opacity become VS COLOR0, which the installed Remix
runtime captures when the pixel shader is null. A stable white 2D texture
provides the material identity, with opacity taken from COLOR0 rather than
that texture's alpha. Stage 1 is disabled for this draw only.

This is an approximation: noise is evaluated at existing mesh vertices,
not at every pixel. Fine detail is reduced; soft depth intersections become
ordinary depth testing. It is not a general fire or transformation fix.
No game texture readback or new geometry is used. Shader, textures, constants,
sampler, render and texture-stage state are restored even on partial setup
failure. Unsupported vertex-volume formats retain the old raster path.

Log: V27-SMOKE seen/converted/failed and the format support result. A converted
counter proves setup, not visible correctness in Remix. F8 VOLUME_SMOKE is
limited to newly admitted capture samples, avoiding a line on every draw.
Compatibility/CaptureVolumeSmoke=0 disables the new path; default is 1.

## Bus

Only PS AD1D07A9D5D14821 / VS C54256E377F18198 with a ready baked paint
texture and successful UV/stage setup is changed. The ready albedo is exposed
as a single FFP texture instead of leaving the original multi-sampler pixel
shader attached. RGB selects the texture, ignoring VS damage colour. Existing
LOD alpha, input UV0, geometry, generated texture and its identity are kept.
This tests a different material delivery path; the flicker's root cause has
not been conclusively isolated.

Log: V27-BUS attempted/converted. F8 BUS_CAPTURE applied records the path.
Compatibility/CaptureBakedBusMaterial=0 disables it; default is 1.
The existing profile's useVertexCapturedTexcoords=False is retained.
No global vertex-colour setting is changed.

## Verification and limits

Eight x86 tests and one x64 test pass. The new shader compiles as vs_3_0;
its constant bindings, volume sampler and output semantics are checked.
A separate native D3D9 hardware test renders a synthetic 4x4 target with
known 3D noise and verifies blended RGB (130,66,33; tolerance 3), complete
restoration including non-null previous VS/PS/vertex texture and nonzero
scratch constants, and unchanged state when invalid parameters are rejected.
That test uses the native driver, not Remix. Remix compatibility and the
actual gameplay appearance still need user testing.

Transformation lines, extended whip disappearance, culling, window emission
and other unresolved effects are not claimed fixed in v27. The installation
changes only the ASI, backs up the actual previous binary and preserves
the current INI, bridge and Remix configuration.

Vertex texture API reference:
[Microsoft: Vertex Textures in vs_3_0](https://learn.microsoft.com/en-us/windows/win32/direct3d9/vertex-textures-in-vs-3-0).

## Installation on 2026-09-28

The user had removed the ASI and renamed the Remix loader for vanilla testing.
At the user's explicit request v27 was installed with -InstallMissing, and
d3d9.dll was copied from the verified d3d9123.dll, preserving that source.
There was no prior ASI to back up. restore-previous.cmd restores its absence;
it does not disable the restored Remix loader. Configuration hashes match.
Installation checks covered both present-ASI and absent-ASI rollback states.
See out/v27/install-verification.json. No gameplay validation was performed.
