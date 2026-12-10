UPDATE 2026-09-26: black-material regression hotfix applied.
> Historical version-specific report; see the [current documentation index](INDEX.ru.md).

The v23 global vertex-color change caused a user-reported city-material regression.
ignoreAllVertexColorBakedLighting is now True in both game configuration files.
ASI is unchanged. Original particle colors still require an isolated solution.
Installer updated and tested (install, repeat, rollback, unrelated settings preserved).
The historical False setting described below is superseded. Visual retest pending.
# v23: vehicle glass and particle colors — 2026-09-26

Installed to the real game with approved filesystem escalation. ASI SHA256:
`27EF90B2274D52C677A65834042BA7444FC8707B0B3C93732A51658788598221`.
Only ASI, rtx.conf and user.conf changed; the only config key changed is
`rtx.ignoreAllVertexColorBakedLighting = False`. The exact source snapshot,
new capture summaries, previous runtime log and fetched runtime sources are
under out/v23. Rollback is out/v23/package/restore-previous.cmd; it restores
the old ASI and the original value of our option, preserving later sun/UI edits.

## New evidence

Four captures: 20260926_114842_365, 115008_945, 115023_878, 115123_100.
Hero consume bool b0=1 present in first capture (32 samples); later captures
contain b0=0. Full procedural consume mixing is still not implemented.
Bus body AD1D... has baked=1 in all three captured calls. Bus glass 9ACD...,
VS 569AA5D7D2C6048B, has donor=-1 in all twelve captured calls: s0 shadow,
s1 cubemap, s3 damage. No diffuse. New exact-pair rule exports c50 tint and
c78 near opacity into immutable RGBA texture. c68 LOD opacity goes through
stage0 alpha TFACTOR, not texture hash. This approximates glass; shader damage,
distance tint and original cubemap blending are not reproduced in RTX.

Fire 2075... has successful binding, UV and stage override. The v22.1 runtime
log confirms global vertex-color blocking is true. In the public fork source
this gates COLOR0 upload even for marked particles. The existing config marks
E0289E1A97E77F06 as particle. Its saved 4096x4096 DXT3 atlas contains flames,
smoke and red/white transformation strands (inspection image in evidence).
Correspondence to the live atlas is strongly suggested by format/size/content,
but no live DDS content hash was available in these F8 captures.

Sources downloaded for inspection (public branch may differ from installed DLL):
- https://raw.githubusercontent.com/sambow23/dxvk-remix-gmod/gmod-numos3/src/d3d9/d3d9_rtx.cpp
- https://raw.githubusercontent.com/sambow23/dxvk-remix-gmod/gmod-numos3/src/d3d9/d3d9_rtx_utils.cpp

Additional exact PS/VS pair 2F8F.../835B... routes texture*vertex RGBA.
Sprite metadata now temporarily disables FFP LIGHTING to preserve the shader's
explicit vertex-color source; original render state restored after each draw.
Small direct sprite textures join the existing bounded F8 dump selection.

Native F6 works in this log: mode=2, addedCandidates>0, faults=0. It still does
not guarantee offscreen reflections; candidate availability/occlusion remains.
No culling algorithm or budget change in v23.

## Validation and remaining work

7 x86 tests + 1 helper test pass. Four new captures: 33 shader fixtures and
1085 recovered camera draw records pass. Installer tested in isolated fixture:
install, repeated install, rollback, later sun/UI edits preserved, corrupt
package rejected. Actual installed hash and both changed options verified.
No visual game test yet. The profile may also affect previously tagged decals;
test for color regressions. Infection multi-layer materials, window emission,
full consume effect and complete offscreen scene retention remain unresolved.

The fetched fork does not support D3DTA_ALPHAREPLICATE in convertTextureArg;
multi-stage factor path is FFP-only. v22 window-glow metadata remains insufficient.
Do not claim all missing lit windows were fixed by this update.
