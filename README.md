<div align="center">

<img src="crates/sph-app/assets/icon.svg" width="88" alt="SweepSpot icon">

# SweepSpot

**Find the sweet spot for your speakers and your seat.**

Plan your room, measure with a USB microphone, and let the numbers say which placement really sounds best.

[![Latest release](https://img.shields.io/badge/release-v0.5.1-2563eb?style=flat-square)](https://github.com/edgesff/SweepSpot/releases/latest)
[![CI](https://github.com/edgesff/SweepSpot/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edgesff/SweepSpot/actions/workflows/ci.yml)
![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-4b5563?style=flat-square)
![Rust 1.96+](https://img.shields.io/badge/rust-1.96%2B-b7410e?style=flat-square&logo=rust)
[![Built with Slint](https://img.shields.io/badge/UI-Slint-2379f4?style=flat-square)](https://slint.dev)
[![License: PolyForm Noncommercial 1.0.0](https://img.shields.io/badge/license-PolyForm%20Noncommercial%201.0.0-6b7280?style=flat-square)](LICENSE.md)

[**Download**](#download) · [Features](#features) · [Quick start](#quick-start) · [Examples](#what-it-tells-you) · [Docs](#documentation) · [Changelog](CHANGELOG.md) · [Build](#building-from-source)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/planner-dark.png">
  <img src="docs/images/planner-light.png" alt="The SweepSpot room planner: a top view of a room with a heatmap of the best seats, two speakers, two subwoofers, the listening seat and a placement score of 72 out of 100">
</picture>

</div>

## How it works

| 1 · Plan | 2 · Measure | 3 · Compare |
| :-- | :-- | :-- |
| Draw your room and drop in speakers, subwoofers and your seat. Live heatmaps show where everything sounds best. No microphone needed. | Sweep every speaker in one run with a USB measurement mic such as the **miniDSP UMIK-1**. | Move a speaker and measure again. SweepSpot ranks the placements, says whether the difference is real, and what to set on your receiver. |

It judges placements **as you actually hear them**: all speakers and subwoofers added together, across your listening area, with an honest ± on every score.

## Download

SweepSpot is a single portable executable: nothing to install, no DLLs to carry along.

| Platform | Download | Notes |
| :-- | :-- | :-- |
| **Windows**<br><sub>x64</sub> | [sweepspot-windows-x64.exe](https://github.com/edgesff/SweepSpot/releases/latest/download/sweepspot-windows-x64.exe) | Keeps its data in a `SweepSpot data` folder next to it, so both fit on a USB stick. Not code-signed yet: if SmartScreen asks, choose *More info → Run anyway*. |
| **Linux**<br><sub>x64</sub> | [sweepspot-linux-x64.tar.gz](https://github.com/edgesff/SweepSpot/releases/latest/download/sweepspot-linux-x64.tar.gz) | Talks to PulseAudio / PipeWire. Needs `libxkbcommon-x11-0`, `libfontconfig1` and OpenGL (every desktop install has them). |
| **macOS**<br><sub>Apple Silicon</sub> | [sweepspot-macos-arm64.tar.gz](https://github.com/edgesff/SweepSpot/releases/latest/download/sweepspot-macos-arm64.tar.gz) | Not signed yet: run `xattr -d com.apple.quarantine sweepspot` once after unpacking. Asks for microphone access on the first measurement. |

Checksums, earlier versions, and release notes are on the [Releases page](https://github.com/edgesff/SweepSpot/releases) and in the [Changelog](CHANGELOG.md). On an Intel Mac, [build from source](#building-from-source).

> [!TIP]
> No measurement mic yet? Start it with `--demo` and try everything on a simulated room.

## Features

### Room planner: no hardware needed

<table>
  <tr>
    <td width="50%"><img src="docs/images/map-best-seat.png" alt="Best seat heatmap"><br><b>Best seat</b>: where you would sit best.</td>
    <td width="50%"><img src="docs/images/map-speaker-spot.png" alt="Speaker spot heatmap with a Best spot marker"><br><b>Speaker spot</b>: where the selected speaker sounds best. Its partner follows, mirrored.</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/map-standing-waves.png" alt="Standing wave pattern at 95 Hz"><br><b>Standing waves</b>: the room's bass at any frequency, animated.</td>
    <td width="50%"><img src="docs/images/map-clarity.png" alt="Clarity (C50) map"><br><b>Clarity</b>: how clear the sound would be wherever you sat, furniture shadows included.</td>
  </tr>
</table>

- **Drag everything**: speakers, subwoofers, the seat, the walls. Or start from a preset: stereo, 2.1, two subs, 5.1.
- **Live placement score** with its parts: bass smoothness, stereo image, wall and floor bounce.
- **Bass at your seat** with the room's resonances, how long each rings, and first-reflection points.
- **Room acoustics in 3D**: rays traced past your bed, desk, sofa and rugs give reverberation time per octave, C50/C80 and the strongest reflections.
- **Auto-place** searches for a better layout, acoustic panels included, and animates everything there. Pinned items stay put. Undo/redo; the plan saves itself.

### Measure and compare

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/measure-dark.png">
  <img src="docs/images/measure-light.png" alt="The Measure view: two measured positions with scores, a breakdown of why Position 2 scores 57, and frequency responses of six speakers">
</picture>

- **Every speaker in one run**: synchronized swept sine, any channel count (stereo, 2.1, 5.1, 7.1…).
- **Bass as you hear it**: mains and subs summed coherently with real arrival times and an LR24 crossover.
- **Honest comparisons**: every score has a ±, a probability of being best, and ties are called ties.
- **Knows what you moved**: unmoved speakers are a fixed reference, so a move is measured to the millimetre and a nudged mic is caught.
- **Receiver-ready**: sub delay, polarity and level, plus distance, delay and trim per channel.
- **Signal-chain check** catches Dynamic EQ, AGC and compression before they spoil a comparison.
- **Works with clock-drifting USB mics** thanks to an acoustic timing reference, like REW's.
- **Pauses your music** (Spotify, browsers, media players) while measuring and resumes it after.

<details>
<summary><b>Full feature list</b></summary>

**Room planner** (the app opens here)
- An interactive **top view of your room**: drag the speakers, subwoofers and your seat, drag
  the walls to resize the room, or start from a room and layout preset (stereo, 2.1, two subs,
  5.1).
- The seat always **faces the speakers**: put them in front of it, level with it or behind it
  and it turns to the middle of the pair (speakers toe in to the seat). **Aim at** a wall to
  set them up along it, or at a **corner** to set them up across it at 45°, one near each wall,
  with the seat on the corner's diagonal. Maps and mirroring follow the way the layout faces;
  Auto-place faces the wall or corner that the speakers are set up at.
- A live **heatmap** of the floor: where you would sit best, where the selected speaker sounds
  best (its partner follows, mirrored), or the **standing waves** at any bass frequency,
  animated.
- A live **placement score** with its parts (bass smoothness, seat-to-seat consistency,
  stereo triangle, wall interference), the predicted **bass curve at your seat** with the
  room's Schroeder frequency, the room's resonances with how long each rings (axial modes
  longest), first-reflection points with their delay and level against ITU-R BS.1116 (where an
  absorber helps), and plain-language tips with concrete distances.
- **Boundary loading** judged the way Allison measured it: the floor and the two nearest walls
  together, so equal distances to them (one deep dip) are told apart from staggered ones, with
  the front-wall distances that spread the dip. Multi-sub advice and the two-sub preset follow
  Welti & Devantier (subs at opposite wall midpoints).
- **Room acoustics in 3D** above the bass: rays traced through the room bounce off the walls,
  floor, ceiling and the furniture you draw (bed, desk, cabinet, sofa, with their height; rugs on
  the floor, absorbing panels on the walls), each with its own absorption. You get the
  reverberation time per octave against a target for the room's size, clarity (C50/C80), the
  energy arriving at your seat over the first 150 ms, the strongest first reflections (a desk top,
  the floor, a side wall), shadows when furniture stands between a speaker and your ears, and
  what a rug, sofa or panels would change. A **Clarity** map shows how clear (C50) the sound
  would be wherever you sat, furniture shadows included.
- **Auto-place** searches for better places for the seat, speakers and acoustic panels that are
  not pinned and animates everything there. It keeps the room usable (the speakers wide apart
  at the front, a place to sit, a way from the door), by settings you can change; undo/redo;
  the plan is saved automatically.

**Measurement**
- Log-sweep measurement of every selected speaker in **one run** (synchronized swept sine),
  any number of channels (stereo, 2.1, 5.1, 7.1…), each with a **role** (L, R, C, Sub,
  surrounds, rears, full range).
- **Acoustic timing reference** (like REW's): works with USB mics that have their own clock.
  Clock drift between mic and DAC is measured and corrected; relative delays are accurate to
  a few microseconds (millimetres). The reference speaker is swept again at the end, which
  also measures how much a result wobbles within one run.
- **Signal-chain check**: the same sweep at 0/−10/−20 dB catches loudness compensation /
  Dynamic EQ, AGC, compression and distortion that would silently ruin comparisons.
- UMIK-1/UMIK-2 calibration files; live **dB SPL meter** (Z/A/C, Sens Factor or user
  calibration); level check with band-limited pink noise.
- **Pauses your music players** (Spotify, browsers, media players: Windows media controls,
  MPRIS on Linux, Spotify/Music on macOS) during a measurement and resumes exactly the ones it
  paused.

**Judging a placement**
- **Bass as you hear it**: the mains and subwoofers are added *coherently* on a common,
  drift-corrected time axis with the real arrival times and an LR24 crossover, not judged
  one by one. Verified against the simulator's physical truth to 0.01 dB.
- **Subwoofer integration**: delay (±12 ms), polarity and level are optimised per placement
  (also with several subs), and reported in receiver language ("set the sub distance 0.42 m
  longer").
- **Listening area**: optional 3 or 5 mic points per position; bass is judged on the
  area average *and* seat-to-seat consistency. Positions are compared on the points they share.
- **EQ-aware**: if you will apply room EQ, peaks count less and dips count fully (EQ cannot
  fill a cancellation).
- Score parts: bass smoothness, bass decay (ringing), bass level vs your preference curve,
  early reflections, tonal balance (300 Hz–12 kHz vs your curve), stereo image (distance,
  level, response match, stereo angle).

**Comparing honestly**
- Every score carries its **uncertainty** (±), pooled from within-run re-sweeps, repeats and
  speakers that did not move; the ranking reports the **probability each position is the
  best** and marks statistical **ties** ("measure it again to tell them apart").
- **"What did you move?"**: speakers you did not move are a fixed reference. If they change,
  the microphone moved and you are warned; the moved speaker's displacement is measured
  against them to the millimetre, and absolute distances are carried from one position to the
  next.

**Guidance**
- **Room view**: draw the room once (size, seat, speakers); a modal room model is fitted to
  the measurement and predicts the bass across the room for moving one speaker, or the L/R
  pair mirrored, with a concrete next move.
- Receiver/DSP table: distance, delay and trim per channel.
- Per-speaker breakdown, plain-language hints (boundary dip, room mode, early reflection),
  best-of-each-speaker suggestions.

**Sessions**
- Every take is kept with its provenance (mic, calibration, devices, level, temperature) and
  **autosaved atomically** (with a backup), restored on start; Open / Save as `.sphs`.
  Reports are rebuilt from the impulse responses, so changing an option re-scores everything.
- **Demo devices** (stereo and 5.1, a simulated room with modes, reflections and noise) to
  try everything without hardware: `sweepspot --demo`.
- CSV export.

</details>

## What it tells you

Plain language with concrete numbers. These are real messages from the built-in demo:

| | What SweepSpot says |
| :-- | :-- |
| **Ranking** | **Position 2 · 57 ± 0.9**. Tied with Position 1 within the measurement noise (63% likely best). *Repeat it to separate them.* |
| **What changed** | Since Position 1: Right speaker 35 cm closer to the seat, measured against Left, which stayed put. |
| **Subwoofer** | Delay +1.00 ms (*on a receiver: set its distance 0.34 m shorter*), polarity inverted, level +8.0 dB. |
| **Seat** | Seat 0.47 m from the back wall behind it. Move it at least 1.00 m out. |
| **Bass** | 10 dB bass cancellation around 137 Hz. Use the Best seat or Speaker spot map to move out of it. |
| **Reflections** | The right wall reflects the Right speaker 4 dB below the direct sound, 2.5 ms late. A panel at its marker reduces it. |
| **Acoustics** | The room is lively: 1.23 s in the mids, target 0.15–0.40 s. Add soft furnishings. |

## Quick start

1. **Place the mic** at your listening position, ear height, pointing at the ceiling. Load its
   **90°** calibration file (miniDSP gives you one for your mic's serial number).
2. **Pick devices**: the microphone and the output; tick the speakers and set each one's role.
   The REF speaker is the timing reference (never a subwoofer).
3. **Set the volume** with the test noise. Optionally run *Check signal chain* once.
4. **Say how to judge**: room EQ or not, your crossover, and whether to measure a listening
   area (3 or 5 mic points).
5. **Measure**, and keep quiet.
6. **Move one speaker** 10–30 cm, tick it under *What did you move?*, measure again.
   If two positions tie, **Repeat** the leader.

> [!NOTE]
> Plan first in the **Room planner** (no hardware), then switch to **Measure** to confirm it with the microphone.
> Typing the tape-measured distance from the mic to the REF speaker gives absolute distances for every speaker.

## Command line

```sh
sweepspot                        # open the app (starts in the Room planner)
sweepspot --demo                 # simulated room, measured twice automatically
sweepspot --demo=5               # five demo runs, moving one speaker per run
sweepspot --demo=0               # just select the demo devices
SPH_AUDIO_HOST=alsa sweepspot    # Linux: raw ALSA instead of PulseAudio / PipeWire
```

In the demo, the simulated room moves whatever you tick under *What did you move?*, so you can
practise the whole loop. A headless measurement is handy for checking hardware from a terminal:

```sh
cargo run -p sph-audio --release --example measure -- --list      # list device ids
cargo run -p sph-audio --release --example measure                # demo devices
cargo run -p sph-audio --release --example measure -- \
    --input "<id>" --output "<id>" --channels 0,1 --level -15     # your hardware
```

<details>
<summary>Sample output (demo devices)</summary>

```text
Output: 48000 Hz, 2 ch. Measuring channels [0, 1] at -15 dBFS…
Recorded 12.6 s at 48000 Hz (xruns: 0, overflow: false)
Clock drift +48.8 ppm · latency 173.5 ms · repeatability 0.00 dB
  Left           score   55  delay  -0.000 ms (  -0.0 cm)  level  +0.0 dB  bass ±2.4 dB  SNR 102 dB
      - Peak of +7 dB at 56 Hz: a room mode. Moving the speaker or the seat changes how
        strongly it is excited.
      …
  Right          score   58  delay  -0.033 ms (  -1.1 cm)  level  -0.8 dB  bass ±2.2 dB  SNR 102 dB
      - Strong early reflection (-5 dB) 2.1 ms after the direct sound: a surface with a 0.73 m
        longer path (desk, floor, side wall or ceiling). Toe-in, moving the speaker forward of
        a desk edge, or absorption at the reflection point weakens it.
      …
  Front L/R: Left and Right are equidistant (within 1.1 cm).
  Placement score 61/100
    Bass smoothness       90 ±1.9 dB, 25–250 Hz, Left + Right (no EQ)
    Bass decay            64 148 Hz rings 177 ms (together)
    Bass level             0 -7.6 dB vs your shelf (+4 dB)
    Early reflections     13 strongest -5 dB re direct sound
    Tonal balance         61 3.7 dB from target above 300 Hz · tilt -1.6 dB/oct
    Image                 87 Δ 1.1 cm · Δ 0.8 dB · response Δ 1.8 dB
```

</details>

## Portable

Everything (settings, room plan, autosaved session) lives in a `SweepSpot data` folder next to
the exe. Carry both on a USB stick or copy them to another PC. *About* shows the folder and
opens it. If the exe's folder can't be written (e.g. Program Files), or the exe was started
straight from a zip, SweepSpot uses `%APPDATA%\SweepSpot\data` instead.

<details>
<summary>Upgrading from Speaker Position Helper</summary>

The app used to be called Speaker Position Helper. The first time the data folder is created,
it copies in the files kept under that name: from a `Speaker Position Helper data` folder next
to the exe and from `%APPDATA%\Speaker Position Helper`. Sessions (`.sphs`) and room layouts
(`.sphroom`) saved under the old name open as before.

</details>

<details>
<summary>Platform notes</summary>

- **Windows**: in *Sound settings → the UMIK → Properties*, turn off audio enhancements and
  keep the input volume fixed between measurements. Laptop mic arrays apply voice processing
  (noise suppression / echo cancellation) and are a poor substitute for a measurement mic.
- **Linux**: the app talks to PulseAudio / PipeWire (via `pipewire-pulse`) by default.
  To use raw ALSA instead, start it with `SPH_AUDIO_HOST=alsa`.
- **macOS**: the first measurement triggers the microphone permission prompt. When you
  bundle the app, add `NSMicrophoneUsageDescription` to `Info.plist`.

</details>

## Building from source

Install Rust with [rustup](https://rustup.rs) (stable, 1.96 or newer), then:

```sh
cargo run --release                  # the app
cargo run --release -- --demo        # demo mode with two simulated measurements
cargo test --workspace               # DSP unit + end-to-end tests (simulated room)
```

<details>
<summary><b>Windows</b></summary>

The default MSVC toolchain needs the *Visual Studio Build Tools* (C++ workload).

Natively with the GNU toolchain, unpack a MinGW-w64 build (e.g. WinLibs UCRT) to
`%USERPROFILE%\mingw64` or set `MINGW_HOME`; `scripts\build.ps1` finds it and builds. The
shared run configurations in `.run\` call it from Rider / RustRover: **Run**, **Run (demo)**,
**Build**, **Build release** and **Clean + Run**. **Release** publishes a new version (see
*Publishing a release* below).

- It builds the `fast` profile (optimized, incremental, no LTO; about 10 s after a Rust edit,
  45 s after a `.slint` edit, exe in `target\fast\`). `-Release` builds the shipping thin-LTO
  profile (`target\release\`), `-DebugBuild` the dev profile (`target\debug\`).
- It always runs cargo (under a second when nothing changed) and ends with `REBUILT` or
  `UP TO DATE`, the exe's path, build time and git commit. It warns if a source file changed
  after the exe was linked.
- `-Run` closes a running copy of the app first (a running exe cannot be replaced), builds,
  then starts it. Without `-Run`, a running copy stops the build with a message.
- The app itself shows only its version (title bar and *About*).

Cross-compiling from Linux/WSL also works: `rustup target add x86_64-pc-windows-gnu`, install
`mingw-w64`, then `cargo build --release --target x86_64-pc-windows-gnu`. Without MinGW on
Windows, `scripts\build-wsl.ps1` does this in WSL into `target\wsl\`.

</details>

<details>
<summary><b>Linux</b> (Debian / Ubuntu)</summary>

```sh
sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev
```

At runtime the app needs `libxkbcommon-x11-0`, `libfontconfig1` and an OpenGL driver
(`libgl1`/`libegl1`, Mesa). All desktop installs have them.

</details>

<details>
<summary><b>macOS</b></summary>

Xcode command-line tools.

</details>

<details>
<summary>Publishing a release</summary>

Run **Release** in Rider, or `scripts\release.ps1`. It:

1. bumps the version in `Cargo.toml`, `Cargo.lock` and the `README.md` release badge (patch by
   default: 0.1.0 → 0.1.1; `-Bump minor`, `-Bump major` or `-Version 1.2.3` for others),
2. formats the code and runs clippy and the tests,
3. commits everything as `Release v0.1.1` (uncommitted work included), tags it `v0.1.1` and
   pushes both,
4. starts the [Release workflow](.github/workflows/release.yml), which builds the Windows,
   Linux and macOS executables and publishes them with SHA-256 checksums, and waits for it. The
   download links above always point at the newest release. This step needs the
   [GitHub CLI](https://cli.github.com) (`gh`), signed in.

It stops before changing anything if the checkout is not on `main`, is behind GitHub, or would
publish your email address (git must use your GitHub no-reply address), and before committing
if a changed file contains your email, user folder or computer name. If a check fails, the
version is set back. `-DryRun` shows what would happen; `-SkipChecks` skips clippy and the tests;
`-NoWait` returns once the build has started; `-Message '...'` adds a line to the commit;
`-Republish v0.1.1` builds a pushed tag again and replaces its executables (when its build
failed for reasons outside the code).

A version with a suffix (`-Version 0.2.0-beta.1`) becomes a pre-release, which the download
links above skip. Pushing a tag by itself publishes nothing: the workflow is started by the
script, or by hand from the Actions tab (*Release → Run workflow* on `main`, with the tag; with
no tag it builds the executables without publishing). It runs on `main` and checks out the tag,
so each release reuses the previous one's build cache, and it refuses a tag that doesn't match
the version in `Cargo.toml`.

</details>

<details>
<summary>Changing the icon</summary>

Edit `crates/sph-app/assets/icon.svg` (40 px and up) or `icon-small.svg` (16–32 px), then run
`cargo run -p sph-app --example make_icon` to regenerate `app.ico` and `icon.png`.

</details>

<details>
<summary>Project layout</summary>

```
crates/
  sph-core/    DSP and judgement, no I/O, fully unit-tested: sweep, deconvolution, timing,
               resampling, calibration, analysis, coherent sums + sub alignment (sum),
               assessment (assess), uncertainty and ranking (ranking), take linking
               (linking), modal room model and bass maps (room), room planner (planner),
               3D room acoustics (acoustics), signal-chain check (chain), physical room
               simulator (sim).
  sph-audio/   cpal play+record engine, device discovery, demo devices (stereo / 5.1),
               media-player pause/resume (media), `measure` example.
  sph-ui/      Isolated Slint UI build.
  sph-app/     Slint UI (ui/*.slint); controller (app.rs), runtime model (model.rs),
               views (view.rs), room planner (planner_view.rs), sessions (session.rs),
               plots (plot.rs), data folder (storage.rs).
  sph-mcp/     Hardware-agnostic headless MCP server (`sweepspot-mcp`) over JSON-RPC 2.0
               stdio exposing hardware profiles, measurement, 3D room planner, crossover/sub
               alignment, Room EQ / MSO / Mixed-Phase FIR / MIMO ART, and DSP export.
docs/
  MEASUREMENT.md   how the measurement, timing and judgement work, with references.
  PLANNER.md       the room planner's models (modes, boundary loading, reflections), their
                   assumptions and limits, with references.
  MCP.md           headless Model Context Protocol (MCP) server tools, safety, and setup.
```

</details>

## Documentation

- **[How measuring works](docs/MEASUREMENT.md)**: the sweep, timing, drift correction and how placements are judged, with references.
- **[How the room planner works](docs/PLANNER.md)**: room modes, boundary loading, reflections and their limits, with references.
- **[MCP Server (`sweepspot-mcp`)](docs/MCP.md)**: hardware-agnostic Model Context Protocol server for AI-assisted room measurement, 3D planning, Room EQ / FIR / MIMO ART, and multi-platform DSP export (also accessible inside the app via **MCP** / `Ctrl+6`).

## Roadmap

- EQ export (CamillaDSP, miniDSP, REW) for the residual after placement.
- WAV export of impulse responses.
- Furniture effects in the bass room model.

## Credits

Written in Rust: DSP in `sph-core`, audio I/O with [cpal](https://github.com/RustAudio/cpal),
UI with [Slint](https://slint.dev). Slint's royalty-free license requires attribution: the app
shows the `AboutSlint` widget in its **About** dialog.

## License

SweepSpot is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE.md) (see [NOTICE](NOTICE)).
You are free to use, study, modify, and share it for personal, hobbyist, educational, and other
noncommercial purposes, provided you keep the license and copyright notices intact. Commercial
use is not permitted without a separate license from the author.
