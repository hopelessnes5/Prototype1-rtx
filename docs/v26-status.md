> Historical version-specific report; see the [current documentation index](INDEX.ru.md).

# v26 — narrowly admit depth-disabled soft particles

2026-09-27. User confirms v25 improved behaviour of visible particles but did
not restore missing smoke/transformation effects, or stop bus body flicker.
New report: extended whipfist disappears after transformation activation.

## Evidence

Eight new F8 captures under the game's `prototype_rtx_capture` folder:
124901_105, 125038_948, 125052_662, 125653_744, 125708_591, 125802_350,
125814_743, 130331_644, all prefixed `capture_20260927_`.
User estimates bus was first/second and whip was last/penultimate; uncertain.

* PS 949E8C98528D9AD4 / VS 634C73BF0907833E appears in the first three
  captures with main-size target, ZENABLE=0, ONE/ONE, no depth writes.
  Its PS samples scene depth itself at s0; s1 is add_color. v25 IsWorldDraw
  unconditionally rejects ZENABLE=0. Recorded world=0 and raster kind=3
  therefore explain why earlier world-only sprite routing never applied.
* The VS outputs direct input UV0 and COLOR0 = input COLOR0 * input UV1.w.
  PS RGB = sprite RGB * sprite alpha * VS RGB * soft-depth attenuation.
  PS alpha is heat data and is not the opacity multiplier for ONE/ONE.
* Smoke PS FC631B227FDDF45E / VS 5BD61BB06A9AF760 uses a 3D Perlin volume
  at s0, scene depth at s1 and no input UV. Current raster-only path remains.
  This is a separate procedural effect, not covered by the new sprite fix.
* Hero PS 5AA647C36853F701 has a procedural consume branch using s4/s6,
  time and interpolated values; ordinary albedo routing does not reproduce
  that branch. v26 does not claim to restore the transformation effect.
* Known bus PS AD1D07A9D5D14821 / VS C54256E377F18198 and BUS_TRACE are
  absent from these eight sampled captures. This does not prove the bus was
  absent: another material/LOD or missing sample remains possible. Prior
  01:25 captures had stable generated bus bindings. No demonstrated fix yet.
* Last two captures have no saved DDS matching known whip material hash
  37B94A4BBBE738CD. The 48-file budget can omit it. AlexWhipfist/mod.usda
  contains material overrides only, not a mesh replacement. No demonstrated
  whip geometry fix yet. Do not hide another texture to work around this.

## Change

Only the exact 949E/634C pair and verified additive/depth-write state can pass
the depth-disabled world filter. Existing main viewport/target, RGB-write and
non-POSITIONT requirements remain. Camera must still recover against a scene
camera from the same frame. User routing overrides and disabled compatibility
flags retain their previous behaviour.

The converted draw retains the original VS and uses s1 as the sprite. FFP RGB
uses texture * captured VS colour. Alpha selects texture alpha only, with
SRCALPHA/ONE blending, avoiding a second multiplication by vertex alpha.
Ordinary LESSEQUAL depth testing replaces PS soft-depth intersection for this
draw only; no depth writes are enabled. Depth states, PS, blend, sampler and
texture-stage changes restore on exit, including partial setup failure.
This approximation can have harder intersections than the original effect.
No global vertex-colour setting is changed (that previously blackened the city).

Log marker: V26-SPRITE textureAlphaAdditive. F8 SPRITE_CAPTURE mode=4 applied=1
means the new route was installed; it is not proof of visible correctness.
Existing Compatibility/CaptureSpriteVertexColor=0 disables it as well as the
v25 sprite conversion; this is not a new configuration requirement.

## Validation

All seven x86 tests and the x64 helper test pass. Across the eight captures,
71 shader fixture checks and 1,874 regular camera reconstructions pass.
Four new soft-particle WVP samples have a sampled same-frame reference camera:
all recover World and round-trip correctly. Five other samples lack that
reference in the sparse F8 log and are explicitly skipped, not counted as
verified. No new alternate-depth camera heuristic was needed.

Gameplay visibility has not been verified. This is a limited particle fix,
not completion of the bus, smoke, consume, whip, culling or window-glow work.
Package changes only the ASI, preserves configuration and makes a verified
backup of the actual installed ASI for rollback.
