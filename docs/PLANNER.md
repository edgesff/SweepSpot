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
The marker level is the loudest of the 1, 2 and 4 kHz octaves, including the speaker's directivity
toward the reflection point (speakers aimed at the seat), the longer path and the wall's or
panel's absorption. **ITU-R BS.1116 / EBU Tech 3276** ask critical listening rooms for
reflections within 15 ms to be at least 10 dB below the direct sound (1–8 kHz). Most untreated
living rooms miss that by a few dB, and that is not necessarily bad: Toole's listening tests
found many listeners prefer lateral reflections for spaciousness.

To keep the Room Planner score consistent with Measure, the planner also scores first-order
broadband (1–4 kHz power-averaged) reflections within 15 ms off all visible room walls (including
behind the seat), the floor (accounting for rugs), and the ceiling using the same domestic
`EarlyReflections::quality` metric (15 % weight in the overall score, alongside 40 % bass, 10 %
seat-to-seat consistency, 20 % stereo image, and 15 % wall/floor boundary interference). Moving
speakers and seat away from nearby boundaries, covering the floor bounce with a rug, or placing
wall absorption panels directly raises the score.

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

Every surface has an absorption and a scattering coefficient per octave band. A ray takes one path
for all bands; where the bands scatter differently, each band's energy is weighted for the choice
made, so that every band keeps its own share on average. A **panel type** can have scattering
coefficients (ISO 17497-1) for a diffuser, typed from a test report or estimated from the width of
its pattern: a rise from 0.10 to 0.55, halfway where the pattern is half a wavelength wide
(Vorländer & Feistel 2022). The **Basic diffuser** has typical values of ours, not those of a
product. A note says when the seat is too close to a diffuser: closer than 3 m to one that works
from the 500 Hz octave band or lower, and half of that for each octave higher (1.5 m from 1 kHz,
0.75 m from 2 kHz). Ceiling panels get no such note, and neither does a diffuser behind a wall. A
diffuser that scatters in one plane only is treated as one that scatters in all directions.

Scattered sound is taken off the first reflection. The reverberation counts it for every surface.
The Early reflections score counts it for treatment whose panel type sets scattering in 1–4 kHz: the
faces of the piece are divided into patches of about 30 cm, and each sends the seat its share after
Lambert's cosine law (Kuttruff 2009, eqn 4.22), at its own delay. What arrives within 1 ms counts
as one arrival, together with the strongest mirrored reflection of that time. The small scattered
share of other surfaces is left out of this score, as are furniture reflections. A real diffuser
sends its sound out in separate lobes, so the level at one seat can differ from this smooth spread.

### Diffusers: what is from the literature, and what is our choice

Full titles are under *References*; Kuttruff here is the 5th edition.

| Part of the model | From the literature | Our own choice |
| --- | --- | --- |
| Level of the scattered sound at the seat | Lambert's cosine law for each part of the surface (Kuttruff, eqn 4.22, p. 122). Cox & D'Antonio (pp. 414–416) warn that it fits early reflections least well and should only be used for them where a surface is large and flat or scatters over the whole half space, and that one-plane diffusers may need lower scattering values; they give no correction | Used for every diffuser, without a correction |
| Patches of 30 cm | No size given | The size; with patches of 10 cm the score is the same to about 0.1 of 100 |
| 1 ms as one arrival | Small reflections a few milliseconds apart act much like one of the same total energy (Kuttruff, p. 218). Ray tracing adds up 5 to 10 ms (p. 320). Sounds less than 25 ms apart also interfere and change the tone (Cox & D'Antonio, p. 151, for the direct sound and a reflection), which adding up energy leaves out | The 1 ms: it is not a limit of hearing |
| One ray path for all bands | A random number decides between a mirrored and a scattered direction (Cox & D'Antonio, p. 409) | The weights per band; each band keeps its share on average |
| Estimate from the pattern width | Start, end and midpoint (Vorländer & Feistel, p. 7) | The exponent of 3, which follows their example curve (Fig. 9) to about 0.04. The depth of the pattern is not considered: a shallow one scatters less |
| Basic diffuser | Close to the maker's test values of a commercial diffuser 23 cm deep. Mean absorption 0.24 for one 20 cm deep (Cox & D'Antonio, p. 233); published absorption runs from about 0.05 to 1 (pp. 233, 320), the highest partly from poor construction | The round figures |
| Distance of the seat | Three wavelengths, or 3 m for diffusers that work from 300 to 500 Hz up (Cox & D'Antonio, p. 46) | Half the distance for each octave higher; a diffuser works in a band from a scattering of 0.30. No note for a ceiling panel, as the seat cannot be moved away from it: the book gives no exception for the ceiling, but does place diffusers above the listeners (p. 47) |
| What counts as a diffuser | No limit given | A mean scattering of 0.30 or more from 500 Hz to 4 kHz; it only decides about the note |

## Known limits

- Rectangular, L-shaped and U-shaped footprints with flat, single-slope, symmetric gable or 4-way
  attic (hipped-to-flat) ceilings; curved walls are not modelled. Vertical **wall construction**
  (`Standard`, `Concrete`, `Drywall`, `Timber`) adjusts the boundary-to-volume absorption share,
  diaphragmatic low-frequency wall damping (stud-wall bass leakage), and SBIR wall reflectivity.
  **Wall openings and open doors** can model a coupled adjacent space (`Free space`, `Small hallway`,
  `Adjacent room`, `Stairwell`, `Open plan`) using the Sabine coupled-volume energy balance
  `α_eff = A₂ / (S_open + A₂)` (excess absorption `max(0, α_eff − α_wall)` in the bass model),
  though 3D Acoustics ray tracing still treats open apertures as `α = 1` and modal frequency shifts
  caused by strongly coupled cavities are not yet solved explicitly.
- Boundary interference (SBIR) incorporates front-baffle diffraction shielding (using the speaker's
  configured cabinet width and height with aspect-capped edges so tall narrow towers and wide
  horizontal centers do not over-shield, with baffle step ≈ `115 / W` Hz) and wall-compliance
  reflectivity, while assuming the woofer radiates from the front baffle and that internal
  baffle-step compensation is already voiced into the speaker.
- Furniture does not change the bass model (wavelengths of metres).
- The 70 % boundary share of low-frequency absorption is an assumption, not a measurement.
  Use *Measure → Room → Apply calibration to Room Planner* to transfer a measured RT60 (adjusted
  for treatment already drawn so damping is not double-counted) and smooth per-role bass response
  shape (replacing the default 45 Hz bookshelf / 22 Hz sub high-pass roll-offs). Both can be
  toggled independently or cleared under *Seats & target*.
- Saved snapshots (`snapshots.json` + `snapshots/<id>.json`) keep `planner.json` untouched as
  the working copy and let you pin any snapshot as reference A to overlay its bass curve, score
  deltas, and moved seat/speaker ghosts in real time.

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
- H. Kuttruff, *Room Acoustics*, 5th ed., Spon Press 2009.
- M. Vorländer, S. Feistel, "Show your scattering coefficients", *Proc. Mtgs. Acoust.* 50, 015003,
  2022.
- T. J. Cox, P. D'Antonio, *Acoustic Absorbers and Diffusers*, 2nd ed., Taylor & Francis 2009.
- M. R. Schroeder, K. H. Kuttruff, "On frequency response curves in rooms", *J. Acoust. Soc.
  Am.* 34(1), 1962.
