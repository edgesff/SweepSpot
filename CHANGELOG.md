# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- **Set toe-in angles stay put**: a speaker with a toe-in angle you set yourself no longer turns when the seat is moved far to one side or behind the speakers.

## [0.3.0] - 2026-12-19

### Added

- **EQ Studio**: a new tab for shaping your system's bass and tonal balance using either your measurements or your Room Planner layout. Includes automatic EQ, multi-subwoofer tuning, room-correction modes, clear before-and-after graphs (frequency response, ringing, timing, and seat-to-seat consistency), live target adjustments, and ready-to-use exports for CamillaDSP, EqualizerAPO, REW, and miniDSP.
- **Custom frequency limits**: choose your own lower and upper frequency range in Settings so scores and measurements focus on the frequencies your speakers actually play.
- **Speaker stands, lifting, and tilt**: place bookshelf speakers on automatic floor stands, custom-height risers, or directly on desks, cabinets, or TV consoles ("No stand"), lift floorstanding speakers onto furniture, and tilt speakers up or down (or let them aim automatically at ear height). Reflections, bass predictions, and 3D views update live.
- **Listening distance locks & quick editing**: type exact distances between your speakers and listening seat in the Properties panel or right on the floor plan, and lock either distance so moving a speaker or the seat moves the whole listening triangle together.
- **TV and TV console**: add a low TV console (speakers can sit on top) and a flat-screen TV with adjustable height above the floor so reflections off the screen are accounted for.
- **Ceiling panels & grids**: hang 5–15 cm absorbing panels under the ceiling (with custom thickness from 2 to 30 cm / 0.8″ to 11.8″), click ceiling reflection markers on the plan to add or remove panels, and arrange multiple panels into an even grid in one click.
- **Wall panel height & air gap**: set how high wall panels hang (or center them on ear height in one click) and stand them off the wall by up to 30 cm to improve deeper bass absorption.
- **Custom panel types**: enter real test-report absorption numbers for your own panels and assign them to any wall panel, ceiling panel, or corner bass trap.
- **Floor covering**: choose bare floor, thin carpet, carpet, or carpet on underlay in room settings so reverberation, clarity, and floor reflections match your room (and the 3D view draws carpet accordingly).
- **Edit multiple items at once**: select two or more items to move, disable, delete, or update shared settings (size, height, thickness, air gap, or panel type) from a single combined card.
- **Privacy-safe debug snapshot**: export a single report (from About or `Ctrl+Shift+D`) that removes personal file paths, device names, microphone serial numbers, notes, and timestamps so issues are safe to share.
- **Colorblind-friendly map palette**: switch placement heatmaps to a colorblind-safe color scheme.
- **Automatic room backup**: SweepSpot keeps a backup copy (`planner.backup.json`) of your last working room layout at each start so it can be recovered if a file is ever damaged.

### Changed

- **Whole-centimetre metric fields & label dragging**: metric fields now display in whole centimetres while still accepting explicit metres, millimetres, inches, feet, and simple math (such as `20+10`). Dragging most field labels left or right smoothly adjusts their value.
- **Easier floor-plan panning**: right-drag (as well as middle-drag and Alt-drag) pans the floor plan from anywhere, including over items; a quick right-click still opens the item's menu.
- **Speaker layout switches keep your room**: switching between Stereo, Stereo + sub, Stereo + 2 subs, and 5.1 now changes only the speakers—your seat, furniture, and treatment stay put, and removed speakers are remembered so switching back restores them.
- **Confirmation before Reset and Import**: Reset and Import now ask first when they would remove items or replace a customized room.
- **Steadier room sound estimates**: changing a rug or piece of furniture now affects reverberation and clarity numbers much more consistently, with far less random variation.
- **Clearer reflection markers & scores**: reflection markers now sit on the actual front face of wall panels and underside of ceiling panels, and the overall room score now factors in early reflections and your floor covering.
- **Multi-item delete notice**: deleting several selected items at once shows how many were removed and reminds you that `Ctrl+Z` brings them back.

### Fixed

- **Damaged room files are kept safe**: if a saved room file cannot be read at startup, SweepSpot sets copies aside instead of overwriting them, opens a default room, and tells you where those copies are.
- **Accurate microphone calibration detection**: generic microphones whose calibration notes contain the word "again" are no longer mistaken for UMIK microphones, preventing a 30 dB loudness error.
- **More accurate planner scores & maps**: seat heatmaps now match automatic crossover settings, room scores reflect custom panel materials and ceiling panels, 3D/side maps refresh properly when moving the seat with subwoofers, overlapping rugs or ceiling panels no longer double-count coverage, and room rotation keeps item orientation correct.
- **Safer pop-ups, saves, exports & edge cases**: pressing Enter no longer accidentally confirms destructive Reset/Replace prompts, dragging field labels works on group cards, EQ exports handle Windows file paths properly, saving rooms/settings avoids leaving partial files behind, and invalid numbers, missing measurements, or unusual audio/display setups are handled cleanly instead of crashing or drawing blank charts.

## [0.2.0] - 2026-12-15

### Added

- **3D and Side views in the Room Planner** (on GPU/wgpu systems): switch between Plan, 3D, and Side views to inspect your room from any angle, drag speakers, subwoofers, furniture, and seating in 3D, and adjust speaker or listening height directly in Side view.
- **Map projection, 3D standing waves, and reflection inspection**: project the active Best Seat, Speaker Spot, Standing Waves, or Clarity map onto the 3D floor or Side vertical cross-section, view animated standing waves across the full 3D room volume, and inspect individual reflection paths directly from the Acoustics panel.
- **Doors, windows, and bay windows**:
  - Model open or closed, single or double doors on any wall (including corner placement and doorway acoustic leakage).
  - Add glazed windows with optional drapes on any wall, included in both bass absorption and mid/high reflections.
  - Add bay windows on one or more walls with configurable opening, front pane, depth, offset, glazing, and drapes (including flat bay ceilings under sloped roofs).
- **Multi-wall notches**: add and adjust independent wall notches/alcoves on multiple walls alongside standard L-shaped and U-shaped rooms.
- **Speaker toe-in and subwoofer orientation controls**: set custom toe-in angles (or auto-aim at the seat) for main speakers, and choose which wall a subwoofer's driver faces with wall-clearance warnings and acoustic loading modeled automatically.
- **Subwoofer delay toggle**: turn time delay on or off during subwoofer alignment for systems that only offer phase/polarity and level controls, kept in sync across Room Planner and Bass Graphs.
- **Keyboard shortcuts overlay**: quick in-app reference of planner and view shortcuts.

### Changed

- **Faster room-mode solver and non-blocking room edits**: sped up room-mode calculations by 2×–4.5× for L/U-shaped rooms, bay windows, and sloped/attic ceilings, moved mode solves onto a background worker thread with shared deduplicated caching so changing room shapes no longer freezes the window, and added smooth visual-only wall/cutout resize previews.
- **Smoother dragging and background responsiveness**: added modal kernel caching, throttled fast live-drag bass analysis, in-place UI updates, incremental manual subwoofer tuning in Bass Graphs, background settings saving, and CPU core/priority budgeting so heatmaps and 3D simulations stay responsive alongside audio and OS file dialogs.
- **Cleaner Room Planner and Measure layout**: floated the Plan/3D/Side view controls beside the canvas tools for more floor-plan space, added clearer relative placement map labels, and showed tied measurement results without a winner's crown.

### Fixed

- Show acoustic treatment and furniture sizes in the selected length units (metric or imperial) consistently across cards and input fields.
- Keep speaker cabinets and seating the same physical size when dragging vertically in Side view.
- Refresh reflection paths after moving the listening seat and recalculate maps after speaker or seat height changes.
- Guard native file dialogs so concurrent dialogs cannot open over each other and saved files always receive the expected extension.

## [0.1.8] - 2026-12-13

### Added

- Interactive cursor probe on the Bass-at-seat, Bass Graphs, and delta plots that snaps to curves and reads out frequency and level.
- Simulation cost indicator in the Room Planner showing how heavy the current layout is for the live 3D and bass simulation.
- Continuous subwoofer phase control (0–360°) alongside delay and level, replacing the polarity-only toggle.

### Changed

- Reworked the Room Planner bass panel, subwoofer controls, and Properties panel for clearer and more consistent tuning.
- Refactored the subwoofer optimization model with expanded test coverage.

## [0.1.7] - 2026-12-13

### Added

- Acoustic treatment in the Room Planner: place corner soffit bass traps and 5 cm, 10 cm, or 15 cm porous wall panels directly on the floor plan, with modal bass damping and 3D room acoustics integration.
- Live Bass-at-seat plot in the Room Planner showing the combined seat response, multi-seat spread, overlaid per-speaker and per-subwoofer curves, and individual component soloing.
- Multi-seat bass weighting presets and custom per-seat percentage controls for 3-seat and 5-seat listening areas.
- Collapsible control sections in the Room Planner to fold unused groups out of the way.

### Changed

- Replaced the floating selection popup over the Room Planner floor plan with a docked, scrollable Properties side panel supporting multi-selection across speakers, subwoofers, furniture, and acoustic treatment without obstructing the room view.

## [0.1.6] - 2026-12-13

### Added

- Flexible crossover controls supporting custom frequencies (30–200 Hz), automatic per-position crossover selection, and choosing between full-range or high-passed main speakers.
- Measure-mode subwoofer cards with crossover recommendations and interactive per-subwoofer delay, polarity, and level tuning after measuring.

### Changed

- Unified subwoofer tuning across Room Planner, Measure, and Bass Graphs so delay, level, polarity, and receiver distance and phase readouts work identically and stay in sync.

### Fixed

- Fixed the custom title bar's minimize and maximize/restore buttons so they respond reliably on the first click.

## [0.1.5] - 2026-12-12

### Added

- Bass Graphs view breaking down per-speaker and per-subwoofer bass summation, interference, and phase for both measured takes and Room Planner layouts, with live mute, solo, gain, delay, and polarity controls.
- Before-and-after difference (delta) plots comparing two placements directly.
- Inline arithmetic expression support (such as `3.5 + 0.4` or `12 / 2`) in room dimension and position fields.

### Changed

- Expanded Room Planner acoustics feedback, stereo tuning, and linking between measurements and room layouts.

### Fixed

- Requested lower-latency (~21 ms) audio buffers on Linux with fallback to the default buffer size so test sweeps and live level meters stay responsive on PulseAudio and PipeWire.

## [0.1.4] - 2026-12-12

### Changed

- Hardened CI and release workflows against macOS runner provisioning flakes so release downloads build reliably. (Version `0.1.3` was skipped.)

## [0.1.2] - 2026-12-11

### Added

- PolyForm Noncommercial 1.0.0 license (`LICENSE.md` and `NOTICE`), displayed in the About dialog and bundled in Linux and macOS release archives.

### Changed

- Prepared the repository for public release, updated the documented MSRV to Rust 1.96, and clarified README badges and roadmap wording.

## [0.1.1] - 2026-12-11

### Changed

- Streamlined CI caching and added the automated release workflow and `scripts/release.ps1` helper (no changes to application features).

## [0.1.0] - 2026-12-11

Initial release.

### Added

- Interactive Room Planner for drawing rooms and positioning speakers, subwoofers, furniture, rugs, and the listening seat, with stereo, 2.1, dual-sub, and 5.1 presets and no microphone required.
- Live acoustic heatmaps for best seat, best speaker spot, animated bass standing waves, and 3D room clarity (C50) including furniture shadows.
- Synchronized log-sweep USB microphone measurements across stereo through 7.1+ surround systems with acoustic timing sync, clock-drift correction for USB mics such as the miniDSP UMIK-1, and automatic media-player pause/resume.
- Placement scoring with uncertainty ranges, tie detection, signal-chain checks for hidden processing (such as Dynamic EQ or automatic volume leveling), and receiver-ready distance, delay, level, and subwoofer polarity settings.
- Built-in Demo Mode (`--demo`) simulating a room so the measurement and comparison workflow can be used without hardware.
