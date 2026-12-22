# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.2] - 2026-12-22

### Added

- **Custom names for speakers, seat, and room elements** (#35): assign custom names to any speaker, subwoofer, listening seat, piece of furniture, opening, or acoustic panel in Properties; names carry through floor-plan labels, cards, the subwoofer panel, map captions, bass curves, and reflection descriptions. Clearing the field restores the default name.
- **Wall openings** (#30): add a doorless pass-through opening to another room (up to full ceiling height) with no door leaf or swing zone—modeled in 3D cutouts, ray tracing, modal damping, room tips, and acoustic-panel placement.
- **Ceiling–wall soffit bass traps** (#32): add horizontal soffit bass traps along ceiling–wall corners with no floor footprint, cross-section-scaled low-frequency damping, and dedicated plan/3D drawing, or switch existing soffit traps between vertical corner and ceiling–wall mounting in Properties.
- **Soffit bass trap mounting height** (#31): set how high a vertical corner bass trap starts above the floor (for example, in the upper half of a corner), clamped cleanly under flat or sloped ceilings with exposed top and bottom faces modeled.
- **Dining tables, chairs, bookshelves, and interior walls** (#33): new room elements for dining tables (open underneath, supports lifted speakers), chairs (seat may sit on them, speakers stay off), loaded bookshelves (higher scattering than smooth cabinets), and interior partition walls (full ceiling height by default, or lower for a half-wall; blocks sound and reflects early reflections).
- **Speaker dimensions & acoustic axis** (#34): enter external cabinet height, width, and depth, horizontal and vertical acoustic-axis offsets on the front baffle (plus optional woofer offset for towers), and mounting height from the floor to the cabinet bottom—with mirror-lock support and rectangular subwoofer sizing. Toe-in and tilt controls are also labeled `H ANGLE (TOE-IN)` and `V ANGLE (TILT)`.
- **Auto-place settings pop-up** (by Ben Diss, @bjdiss, #36): a button beside Auto-place opens its settings, where you can change speaker spacing, listening-triangle ratio, side-wall clearance, front-zone depth, centering tolerance, sofa and wall seat clearance, and door-to-seat walkway width. Settings are saved only when changed.

### Changed

- **Auto-place keeps the room usable** (by Ben Diss, @bjdiss, #36): searches for the best sound only among layouts you could live with—speakers wide apart, clear of the side walls, in the front third and centered; the seat about as far from them as they are from each other, on the sofa or clear of it, off the walls, and reachable from each door; facing the wall the speakers stand at (or the corner chosen under Aim at). A usable layout is taken even if it scores less.
- **Auto-place finds the panel spots first** (by Ben Diss, @bjdiss, #36): finds the best spots for all acoustic panels together before moving them. A panel already on one of those spots stays, and the others move a short way.
- **Pin what Auto-place must leave** (by Ben Diss, @bjdiss, #36): the Speakers, Sub, Seat, and Treatment switches from #26 are removed. Auto-place moves the seat, speakers, subwoofers, and acoustic panels that are not pinned (group pinning now includes acoustic panels). When everything is pinned or disabled, the button is greyed out and says why. Legacy `auto_place` entries in saved files are ignored.

### Fixed

- **Auto-place keeps locked distances** (by Ben Diss, @bjdiss, #36): a Left–Right or Head–Speakers distance locked in Properties now stays fixed when Auto-place runs; with both locked, the listening triangle keeps its size and moves as a whole (including with speakers at different heights or standing askew).
- **Wall panels stay clear of wall openings**: Auto-place now treats doorless wall openings like windows and doors, moving existing panels off them instead of leaving them hung across an opening.
- **Disabled speakers skipped in first reflections** (by Ben Diss, @bjdiss, #36): disabled main speakers are excluded from early-reflection checks.
- **Edits while things glide into place** (by Ben Diss, @bjdiss, #36): an edit made while Auto-place's result is still moving into place now works from where things are going instead of leaving them halfway, and keeps the completion notice.
- **One Tab press per field** (by Ben Diss, @bjdiss, #36): Tab in the room size and Properties fields goes straight to the next field instead of taking two presses.

## [0.3.1] - 2026-12-21

### Added

- **Sound Lab**: a new interactive learning tab with 40 hands-on acoustics labs covering standing waves, subwoofer placement, early reflections, floor bounce, EQ, diffusion, door and window leakage, panel air gaps, and more—complete with illustrated guides and direct links from Room Planner tips and item cards.
- **Command palette (`Ctrl+K`)**: quick-jump overlay for switching tabs, running common actions, and opening any Sound Lab lesson.
- **Choose what Auto-place moves & panel placement** (by Ben Diss, @bjdiss, #26): switch Speakers, Sub, Seat, and Treatment on or off above Auto-place (choices are remembered; unavailable options are greyed out and explain why). With Treatment on, acoustic panels already in the plan move onto open walls (clear of windows, doors, bass traps, and tall furniture) or stay on the ceiling to treat the strongest early reflections. Pin a panel to keep it where it is.
- **Front and back wall reflections in Rays** (by Ben Diss, @bjdiss, #27): the floor plan now also draws first reflections off the wall in front of you and the wall behind you (and off the walls behind you when facing a corner), with clickable markers like the side walls and a new **Front/back** button next to Rays to hide them. They are shown only and do not change the score.
- **Undo toast for Measure & EQ actions**: deleting a measurement position or resetting EQ shows a temporary toast with a one-click **Undo** button.
- **Group selection actions**: rotate, center, pin, disable, or delete multiple selected items together from the quick selection bar and right-click menu.
- **Side-view wall compass & all-wall cross-sections**: switch between Left, Right, Front, and Back walls from a floating mini room compass in Side view, with cross-section slices following sloped ceilings, L/U cutouts, and bay windows.

### Changed

- **L-shaped room wing editing**: view and edit L-shaped rooms as a main room plus a wing extension while keeping placed items anchored.
- **Clearer plan labels & pill layout**: automatic collision avoidance keeps measurement, distance, and reflection pills readable on the floor plan, and speaker labels now show `Main L`, `Main R`, `Sub 1`, and `Sub 2`.
- **Resizable & collapsible Measure rails**: drag to resize the Setup and Positions rails or collapse the Setup rail; layout preferences are remembered between sessions.
- **Smart temperature unit defaults**: bare room temperature entries now default to °F in imperial mode and °C in metric mode.
- **Title bar & workspace polish**: refreshed custom title bar, styling, and controls across the app, and isolated the compiled UI into its own crate for faster Rust rebuilds.

### Fixed

- **Set toe-in angles stay put** (by Ben Diss, @bjdiss, #24): a speaker with a toe-in angle you set yourself no longer turns when the seat is moved far to one side or behind the speakers.
- **Windows and drapes in the Early reflections score** (by Ben Diss, @bjdiss, #28): a first reflection that lands on a window or on a bay's glass now uses that glass and its drapes in both the score and the plan's reflection marker, matching the 3D simulation. Closing drapes at a reflection point lowers the marker level and raises the score.
- **TV sizing & rotation edits**: moving or resizing a default flat-screen TV now works cleanly at thin depths (down to 3 cm), including after rotating it 90°.
- **Ceiling clamping & multi-item vertical drags**: moving the seat or speakers under sloped ceilings keeps their heights inside the ceiling envelope, and vertical drags in Side and 3D views move multi-selected items rigidly without drifting.
- **Bay reflection markers & colorblind palette refresh**: reflections hitting a flat bay pane are labeled as bay window reflections, and toggling the colorblind-friendly map palette immediately redraws 3D and Side views.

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
