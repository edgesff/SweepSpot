# How the measurement works

## The problem with USB microphones

A USB mic like the UMIK-1 has its own sample clock, independent of the DAC that drives the
speakers. Two consequences:

1. **Unknown latency.** The time from "start playback" to "sample recorded" is unknown and
   changes every time streams are opened (100–300 ms is typical on Windows shared mode).
2. **Clock drift.** The two clocks differ by tens of ppm. Over a 15 s run, 50 ppm is
   0.75 ms ≈ 26 cm of apparent distance: useless for placement unless corrected.

There is no loopback channel to measure either directly. REW solves this with an
*acoustic timing reference*: a known signal from one speaker. This app does the same.

## The program

One measurement is one continuous play+record session:

```
| 0.5 s | REF sweep | gap | spk 2 sweep | gap | … | REF sweep | 1 s tail |
```

- Every sweep is the same **synchronized exponential sine sweep** (10 Hz – 20 kHz, ~3 s),
  per Novak et al. (2015).
- The **reference speaker** (first ticked) is swept first *and* last.

## Analysis (`sph-core/src/analysis.rs`)

1. **Rate conversion.** If the mic runs at a different nominal rate (e.g. 44.1 vs 48 kHz)
   the recording is resampled (Kaiser-windowed sinc, `resample.rs`).
2. **Deconvolution of the whole recording** with the sweep, using regularized spectral
   division `H = Y·X* / (|X|² + ε(f))` (Kirkeby et al.), with ε small in band and large out
   of band. Each sweep event becomes an impulse response at
   *event start + latency + acoustic delay*. Harmonic distortion lands *before* each impulse
   (Farina), well away from the windows used.
3. **Latency search.** The known event schedule is slid over a 1 ms peak envelope of the
   deconvolved signal (with a −45/+60 ms tolerance per event for different speaker
   distances). The best-scoring offset locates every event coarsely.
4. **Drift estimate.** The two reference arrivals are refined to sub-sample precision (max
   of the 8× band-limited upsampled Hilbert envelope + parabolic interpolation,
   `timing.rs`). Their measured spacing ÷ scheduled spacing = clock ratio ρ.
5. **Drift correction.** The original recording is resampled once by (rate ratio × ρ) and
   deconvolved again. Now recording time = program time + constant.
6. **Relative delays.** For each speaker: `delay = (arrival − scheduled start) − reference
   offset`, where the reference offset is the mean of the two reference arrivals. Delays
   are therefore relative to the reference speaker; enter the reference's tape-measured
   distance to get absolute distances.
7. **Responses.** Each IR is windowed (−30 ms … +500 ms, giving ~2 Hz resolution for
   room modes), FFT'd, calibration-corrected and fractional-octave smoothed.

Accuracy (simulated, see `crates/sph-core/tests/end_to_end.rs`): relative delay error
< 10 µs (≈ 3 mm) with ±80 ppm drift and 44.1↔48 kHz rate mismatch.

## Metrics and hints (`insights.rs`)

- **Bass smoothness**: standard deviation (dB) of the 1/6-octave response between 35 and
  300 Hz (subwoofers: 20–150 Hz) after removing a straight-line trend on a log-frequency
  axis (so speaker roll-off doesn't count). Lower is better; the position list ranks on
  the mean over the main speakers.
- **Bass ringing** (`groupdelay.rs`): from a wavelet-like time–frequency map (20–300 Hz,
  bandwidth f/8, −20…400 ms), the time each frequency takes to fall 20 dB below its peak,
  with the analysis filter's own Gaussian decay k = √(2 ln 10)/(2πσ) removed in quadrature,
  √(t² − k²). The longest above the low edge (1.15 × the −6 dB extension, kept within
  25–60 Hz; for a subwoofer the extension is taken against its 40–100 Hz level) is the
  speaker's bass ringing; on the summed response it is 15 % of the placement score
  (80 ms or less = 100, 350 ms = 0). A clean impulse reads ≈ 0 ms and an RBJ peaking
  resonance reads within a few percent of its theoretical 20 dB decay (unit tests).
- **Dip** (≤ −6 dB vs trend, 1/12 octave): reported with the quarter-wave boundary distance
  `d = c / (4 f)`, the classic speaker-boundary interference relation (Allison, 1974).
- **Peak** (≥ +5 dB vs trend, ≤ 200 Hz): likely a room mode.
- **Early reflection**: strongest Hilbert-envelope peak 1–20 ms after the direct sound,
  if within 12 dB of it, with its extra path length.
- **Left/right**: distance difference (from relative delays), level difference
  (300 Hz–3 kHz), RMS response difference after level matching (200 Hz–5 kHz).
- **Quality**: per-speaker IR SNR, repeatability of the two reference sweeps (dB RMS,
  100 Hz–10 kHz), clipping, audio dropouts.

## Judging a placement (`assess.rs`, `sum.rs`)

Below ~300 Hz the ear hears the **sum** of every speaker that plays bass. Each speaker's
impulse response is placed on the run's common, drift-corrected time axis (`start_s`), so the
complex spectra can be added exactly as the speakers add in the air. With a subwoofer and a
crossover frequency, an LR4 (24 dB/oct) high-pass is applied to the mains and the low-pass
to the sub before summing; "already in the chain" sums them as measured. An end-to-end test
checks the measured sum against the simulator's own impulse responses added sample by sample
(roughness matches within 0.01 dB).

**Subwoofer alignment.** Per placement, each sub's delay (−12…+12 ms, 0.25 ms grid),
polarity and relative level are found by coordinate descent minimising the detrended
1/12-octave RMS of the sum over the integration band (25 Hz to 2.5 × crossover), minus a
reward for coherent summation (coherent vs power sum around the crossover), plus a small
penalty on large delays (equivalent solutions one period apart). The sub's overall level is
then trimmed so its in-band level matches the target relative to the mains. Results are
reported in receiver terms: a delay of +d ms corresponds to entering a distance d · c shorter.

**Stereo-fed 2.1 subwoofers (`stereo_sub.rs`).** When a subwoofer is fed automatically from a
2-channel stereo output (line-in or speaker-level pass-through, 2.1 integrated amp, or stereo
bass management) with no separate subwoofer output channel, sweeping Left and Right captures
$M_L = H_L + \alpha_L H_{\text{sub}}$ and $M_R = H_R + \alpha_R H_{\text{sub}}$. By linear
superposition their coherent sum $M_L + M_R = H_L + H_R + (\alpha_L + \alpha_R) H_{\text{sub}}$
still equals the true mono-bass response heard at the seat. SweepSpot supports two modes
(plus automatic common-mode detection in 25–46 Hz vs 160–400 Hz when left off):

- *Combined (1 pass)*: keeps single-sweep speed while attributing sub-band peaks/dips to the
  shared subwoofer, raising the take-linking anchor band to 250 Hz–10 kHz so sub moves do not
  trigger false mic-movement warnings, and allowing the subwoofer to be marked as moved.
- *Separate (2 passes)*: Pass 1 sweeps the mains with the subwoofer muted/turned down
  ($H_L, H_R$), and Pass 2 sweeps with the subwoofer on ($M_L, M_R$). High-frequency
  cross-correlation (500 Hz–8 kHz, unaffected by the sub) locks both passes to sub-sample
  precision and verifies that the microphone, mains and volume did not change; complex
  subtraction $(M_L - H_L) + (M_R - H_R)$ (zero-phase band-limited below 320 Hz) recovers the
  exact effective subwoofer impulse response as a virtual `Role::Sub` channel, unlocking
  separate curves, phase/polarity/level alignment (reported as phase-dial degrees, physical
  move distance, polarity switch and sub volume) and the room bass map. Subsequent sub-only
  moves can reuse the cached mains-only pass in one sweep after passing the same HF check.

**Bass smoothness** is the RMS deviation from a smooth trend over the bass band (1/6 octave).
With an EQ plan, the trend is a robust fit that excludes points more than 2 dB above it, so
peaks that EQ can cut are discounted and dips (which EQ cannot fill) count fully. With several
mic points the curves are power-averaged and the mean per-frequency standard deviation across
points ("consistency") is blended in (70/30).

The total score weights: bass smoothness 30 %, bass decay 15 %, bass level vs target 10 %,
early reflections 15 %, tonal balance 15 %, image 15 % (distance/level/response symmetry and
stereo angle).

## Uncertainty and ranking (`ranking.rs`)

A score is a measurement, so it has noise. The noise of one take, σ, is pooled from three
sources: the reference speaker swept at the start and the end of the same run (scored as two
takes), repeated takes at the same point, and speakers whose response did not change between
placements; a prior of 1.5 points with weight 3 keeps it sane with little evidence. A position
with *n* takes per point has σ/√n. The probability that each position is truly the best is
estimated by Monte-Carlo (4000 draws, deterministic seed); positions within 1.645 σ of the
leader are reported as tied, and a repeat of the leader is suggested when it has a single take.

## Linking takes (`linking.rs`)

Between placements, each speaker's 1/6-octave response (100 Hz–10 kHz, level removed) is
compared with the previous one. Speakers the user did not move must be unchanged (RMS
< 0.75 dB, level < 0.5 dB); if *all* of them changed, the microphone probably moved and the
comparison is flagged. An unchanged speaker becomes the anchor: the moved speakers' change in
radial distance is its relative arrival time against the anchor times c, and absolute
distances propagate from a take with a tape-measured distance through the anchors.

## Room model (`room.rs`)

A rectangular-room modal model (separable cosine mode shapes, damping from RT60 per mode
type, so axial modes ring longer than oblique ones, normalised to free-field 1/r) predicts the
bass transfer function from any source point to any receiver (details in `docs/PLANNER.md`).
It is fitted to one measurement: RT60 by grid search, then a smooth (½-octave) per-speaker
magnitude correction absorbing the speaker's own response and what the model misses. The
fitted model predicts the coherent sum, over the listening area and with the alignment
settings, for every cell the moved speaker (or the mirrored L/R pair) could go to; the best
cell within 0.6 m that improves the prediction by more than 0.4 dB is suggested. The fit
residual is shown as a trust indicator.

## Signal chain (`chain.rs`)

The reference speaker is swept at 0, −10 and −20 dB. In an LTI chain the responses differ
only by the gain step; deviations in level (AGC, compression), in the bass or treble shape
(loudness compensation, Dynamic EQ) or in harmonic distortion (THD at a bass and a mid
frequency, from the harmonic impulse responses the log sweep separates) are reported.

## References

- A. Farina, "Simultaneous measurement of impulse response and distortion with a
  swept-sine technique", AES 108th Convention, 2000, preprint 5093.
- A. Novak, L. Simon, P. Lotton, "Synchronized Swept-Sine: Theory, Application, and
  Implementation", J. Audio Eng. Soc. 63(10), 2015. doi:10.17743/jaes.2015.0071
- O. Kirkeby, P. A. Nelson, H. Hamada, F. Orduna-Bustamante, "Fast deconvolution of
  multichannel systems using regularization", IEEE Trans. Speech and Audio Processing 6(2),
  1998.
- R. F. Allison, "The influence of room boundaries on loudspeaker power output",
  J. Audio Eng. Soc. 22(5), 1974.
- REW help: *Making measurements*, acoustic timing reference:
  https://www.roomeqwizard.com/help/help_en-GB/html/makingmeasurements.html
- REW help: *Cal files* (UMIK sensitivity factor):
  https://www.roomeqwizard.com/help/help/html/calfiles.html
