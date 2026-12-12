# How the room planner predicts

The planner judges a layout before anything is measured. Two models split the spectrum at the
room's **Schroeder frequency** f_S ≈ 2000·√(T/V) (T the reverberation time in s, V the volume
in m³; about 150 Hz in a 70 m³ living room at 0.4 s). Below f_S a small room is a resonator
with countable modes, and placement decides the bass. Above it the room behaves statistically,
and the speakers' directivity and the reflections matter more. The planner shows f_S under the
*Bass at your seat* curve, and the 3D acoustics card shows it as its lower limit of validity.
Both show the same number: T is the simulated reverberation time *at* f_S (interpolated between
the octave bands and solved iteratively), not the mid-band one, because the modes stop standing
out where their own damping makes them overlap. Until the simulation has run, the bass model's
*Room sound* setting stands in for T. The transition is gradual, so read f_S as the middle of a
band roughly an octave wide.

Everything here is a planning model. It is accurate to a few dB in rooms with reasonably even
absorption — rectangular, L-shaped or U-shaped, with flat, sloped, gable or 4-way attic ceilings.
Measure the result (the *Measure* tab) before trusting fine detail.

## Bass: modal model (`room.rs`, `planner.rs`)

The pressure from a point source at r₀ to a receiver at r in a rectangular room is the modal sum

```
G(r, r₀, ω) = 4π c²/V · Σₙ ψₙ(r) ψₙ(r₀) / (Λₙ (ωₙ² − ω² + 2j δₙ ω)),   ψₙ = Π cos(nᵢ π xᵢ / Lᵢ)
```

The 4π normalisation makes a source with a flat free-field response read 1/r (Kuttruff,
*Room Acoustics*, ch. 3). Modes are summed up to 320 Hz and evaluated up to 250 Hz. A check
against a sum to 1.5 kHz showed truncation errors below 0.8 dB on the 1/6-octave curves,
so the cut-off is not a source of error worth paying for.

**Sloped, gable and 4-way attic ceilings (`modal2d.rs`, `modal_fem.rs`).**
- When the ceiling slopes along one horizontal axis (single-slope / shed roof, or symmetric gable /
  cathedral roof) on a rectangular floor, the 3D Helmholtz equation stays separable along the flat
  horizontal axis. The 2D rigid-wall Neumann eigenmodes of the trapezoidal (or symmetry-split
  half-gable) cross-section are solved once via mapped Legendre-polynomial Rayleigh–Ritz and
  combined with the 1D cosine modes along the flat axis.
- When all four outer walls slope inward toward a central flat deck (4-way gable / attic ceiling) on
  a rectangular floor, the 3D Helmholtz equation is solved directly using symmetry-reduced 4-sector
  (`Even/Odd_x × Even/Odd_y`) mapped Legendre Rayleigh–Ritz with exact piecewise-smooth quadrature
  split along the diagonal hip creases and flat-deck seams.

**L-shaped and U-shaped rooms (`modal_fem.rs`).** Non-rectangular floor plans break Cartesian
separability in `(x, y)` and introduce re-entrant 270° inner corners with singular velocity fields.
The 2D Neumann Helmholtz eigenproblem on the exact L- or U-shaped polygon is solved once via a
conformal biquadratic ($Q_2$) finite-element mesh with graded refinement around the inner corners
and a banded-Cholesky Shift-and-Invert Lanczos eigensolver. With a flat ceiling, these 2D floor
modes combine analytically with vertical cosines `cos(n_z π z / H)`. When an L- or U-shaped floor
is combined with any sloped, gable, or 4-way attic ceiling, the 2D floor eigenmodes are coupled with
mapped vertical Legendre polynomials `P_r(2z/h(x,y) − 1)` into a full 3D hybrid eigensystem. All
solvers compute per-mode damping from the exact surface-to-volume boundary integral.

**Per-mode damping.** Each mode loses energy where its pressure meets an absorbing surface. For
absorption spread over the boundaries, first-order perturbation of the rigid-wall modes gives

```
δₙ = (c/2) Σᵢ εᵢ (βᵢ₀ + βᵢ₁) / Lᵢ,   εᵢ = 2 if nᵢ > 0, 1 if nᵢ = 0
```

(Morse & Ingard, *Theoretical Acoustics*, §9.5). An oblique mode decays like Sabine's diffuse
field, so the room's RT60 sets it: δ = 6.91/RT60. An axial mode only grazes four of the six
surfaces and decays slower: in a cube with even wall absorption, axial : tangential : oblique
damping is 4 : 5 : 6. The planner assumes 70 % of the low-frequency absorption is on the
boundaries (wall, floor and ceiling panels flexing, windows, bass traps) and 30 % in the
volume (upholstery), which damps every mode alike. In a 4.5 × 6 × 2.6 m room at 0.4 s the
length mode then rings 0.55 s and the oblique modes 0.40 s. The *Room resonances* list shows
each mode's ring time.

**What is scored.** The bass at the seat (or power-averaged over 3 or 5 seats 0.55 m apart) is
smoothed to 1/6 octave. Its roughness (RMS deviation from a straight-line trend on log
frequency, 30–200 Hz) is scored after the EQ the user plans: EQ can cut peaks but cannot fill
a cancellation. Seat-to-seat consistency is the RMS of the per-frequency standard deviation
across the seats. That is the square root of Welti & Devantier's *mean spatial variance*.

**Subwoofers.** Mains get an LR24 high-pass and subs the matching low-pass at the crossover.
Without a sub, bookshelf mains get a 45 Hz 2nd-order roll-off. The two-sub preset puts the
subs at the midpoints of the front and back walls. Of the one-to-four-sub layouts Welti &
Devantier analysed (over 100,000 configurations, 20–80 Hz), wall midpoints were optimal:
four, one per wall, was best, and two at opposite wall midpoints came close to four and gave
more low-frequency output. They found no advantage beyond four subs.

## Speaker-boundary interference (`planner.rs`)

The floor and the nearest walls reflect a woofer's sound back at it, changing the power it
radiates. For a small source at distances x, y, z from three perpendicular rigid surfaces,
its seven image sources at distances dᵢ give

```
W / W₀ = 1 + Σᵢ sin(k dᵢ) / (k dᵢ),   dᵢ ∈ {2x, 2y, 2z, 2√(x²+y²), 2√(x²+z²), 2√(y²+z²), 2√(x²+y²+z²)}
```

(Waterhouse, JASA 1958; Allison, JAES 1974). The response rises to +9 dB at low frequencies
and dips where reflections from several surfaces cancel together. **Equal distances put the
dips on top of each other**: 1 m from the front wall, the side wall and the floor gives an
11 dB dip near 100 Hz. Staggered distances (0.45 / 0.75 / 1.05 m) leave about 3 dB. The
planner evaluates this power response from 40 to 300 Hz for each main speaker, the band where
a box speaker still radiates nearly omnidirectionally. It scores the ripple and the deepest
dip around a straight-line trend, then suggests front-wall distances, leaving room for the
cabinet, that spread the dip.

This replaces the earlier rule, which took only the nearest wall's quarter-wave notch, c/4d.
That rule misses the Allison effect and treats a speaker 0.6 m from the front wall as worse
than one 0.6 m from the front wall and 1.2 m from the side wall.

A quarter of the boundary score is the **floor bounce** on the way to the ears. Its first
notch is at c/(2Δ), with Δ the extra path length. A tower's low woofers push it above
the bass band.

The **listener** has the same problem: ears d from the wall behind get a notch at c/(4d), and
every mode has a pressure maximum at the wall. The planner warns below 0.8 m and gives the
notch frequency.

## Stereo image

Left and right should span 60° at the seat (±30°, ITU-R BS.775 / BS.1116), at equal distances.
The planner scores ±1 cm as perfect and ±15 cm as no credit: 1 cm is about 29 µs of arrival
difference, while about 1 ms pulls the image fully to the earlier speaker. Their side-wall gaps
should also be equal. A seat far off the centre line collapses the image score. Both speakers must
also have an unobstructed direct path to the seat: a room wall (L/U-shaped notch) or tall furniture
blocking direct line of sight collapses the stereo image and penalises the overall placement score.

## Early reflections

Each side-wall reflection is listed with its delay and its level relative to the direct sound.
The level is the loudest of the 1, 2 and 4 kHz octaves, including the speaker's directivity
toward the reflection point (speakers aimed at the seat), the longer path and the wall's or
panel's absorption. **ITU-R BS.1116 / EBU Tech 3276** ask critical listening rooms for
reflections within 15 ms to be at least 10 dB below the direct sound (1–8 kHz). Most untreated
living rooms miss that by a few dB, and that is not necessarily bad: Toole's listening tests
found many listeners prefer lateral reflections for spaciousness. The planner reports the
criterion and leaves the panel to the user.

## Room proportions

Two dimensions within 5 % of a whole-number ratio (1:1, 1:2, 1:3) put axial modes on top of
each other: 4 × 4 × 2 m stacks the first width and length modes at 43 Hz, and their second
modes on the first height mode at 86 Hz. BS.1116 asks for such ratios to be avoided. The planner reports the lowest such
coincidence below 150 Hz. Placement cannot move a mode, but the frequency map shows where it
is weakest. (Welti & Devantier also note that judging room dimensions without the sub and seat
layout is close to meaningless, so this is information, not a score.)

## Above the bass: 3D acoustics (`acoustics.rs`)

Image sources off every bounded outer and inner wall segment, floor, ceiling facet (including all
five facets of a 4-way attic ceiling) and every piece of furniture give the first reflections, with
non-convex visibility tests so inner L/U corners occlude impossible reflections. Stochastic ray
tracing with Lambert scattering and ISO 9613-1 air absorption gives the energy–time curve per
octave, and from it T20, EDT, C50, C80 and the direct-to-reverberant ratio. Diffraction of the
direct sound over furniture or around inner L/U room corners uses Maekawa's barrier formula. The
target reverberation time is BS.1116 / EBU Tech 3276's Tm = 0.25·(V/100 m³)^⅓ (mean of
200 Hz–4 kHz). Its lower limit is the standard's −0.05 s tolerance; the upper limit is relaxed
to 2·Tm (at least 0.4 s) for living rooms.

## Known limits

- Rectangular, L-shaped and U-shaped footprints with flat, single-slope, symmetric gable or 4-way
  attic (hipped-to-flat) ceilings and rigid, locally reacting walls; curved walls, open stairwells
  and coupled adjacent rooms are not modelled. Lightweight walls or rafters leak bass, which reads
  as more damping.
- Speakers are point sources below 300 Hz; the boundary model ignores the cabinet's own
  diffraction (baffle step) and assumes the woofer sits at the front baffle.
- Furniture does not change the bass model (wavelengths of metres).
- The 70 % boundary share of low-frequency absorption is an assumption, not a measurement.
  The *Measure* tab's room fit estimates the room's actual RT60 from a measurement.

## References

- R. F. Allison, "The influence of room boundaries on loudspeaker power output", *J. Audio
  Eng. Soc.* 22(5), 314–320, 1974.
- R. V. Waterhouse, "Output of a sound source in a reverberation chamber and other reflecting
  environments", *J. Acoust. Soc. Am.* 30(1), 1958.
- P. M. Morse, K. U. Ingard, *Theoretical Acoustics*, McGraw-Hill 1968, §9.5.
- H. Kuttruff, *Room Acoustics*, 6th ed., CRC Press 2016, ch. 3.
- T. Welti, A. Devantier, "Low-frequency optimization using multiple subwoofers", *J. Audio
  Eng. Soc.* 54(5), 347–364, 2006.
- ITU-R BS.1116-3, *Methods for the subjective assessment of small impairments in audio
  systems*, 2015 (listening room requirements); EBU Tech 3276, *Listening conditions for the
  assessment of sound programme material*, 1998.
- ITU-R BS.775, *Multichannel stereophonic sound system with and without accompanying picture*.
- F. E. Toole, *Sound Reproduction: The Acoustics and Psychoacoustics of Loudspeakers and
  Rooms*, 3rd ed., Routledge 2018.
- M. R. Schroeder, K. H. Kuttruff, "On frequency response curves in rooms", *J. Acoust. Soc.
  Am.* 34(1), 1962.
