# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.1] - 2027-01-02

### Added

- **Diffusers as panel types**: a panel type can now have a scattering coefficient per octave band next to its absorption, typed from a test report or estimated from the width of the diffuser's pattern. For those without test values, **+ Basic diffuser** in the PANEL TYPE list adds one with typical values that can be edited. Diffusers stand out in violet with stepped well ribs in the 2D plan, 3D/Side views, and MCP SVG floor-plan previews, and the Properties note lists every typed octave band (not only 500 Hz and 1 kHz). The 3D acoustics and the Early reflections score count the sound they scatter to the seat, and a note says when the seat is too close to a diffuser that is not on the ceiling: closer than 3 m (9′ 10″), or less for one that only scatters higher frequencies. `docs/PLANNER.md` lists which parts of the model come from the literature and which are our own choices. Types without scattering values work as before, and rooms saved without them load and save unchanged.

### Fixed

- **Square-room playbook buttons**: **45° Corner**, **Offset**, **Seat only** and **+2nd Sub** no longer close the app.
- **Square-room playbook layouts**: the four moves go by the walls of the room, also of an L- or U-shaped one, and keep clear of furniture. Pinned items and locked distances stay as they are, and a move there is no space for now says so and changes nothing. Before, **45° Corner** could put both speakers and the seat in one place.
- **Auto-place and interior walls**: Auto-place now treats an interior wall as a wall of the room. The speakers and the seat stay together on the side where the speakers are, and keep clear of the wall like any other. Before, it could put one speaker behind it. A wall lower than the speakers and your ears parts nothing; the seat keeps clear of it and the way to the seat goes round it.
- **Auto-place and wall openings**: the way to walk to the seat is now kept free from each wall opening too, not only from each door.
- **Thick panels stay where they hang**: Auto-place no longer takes a thick wall panel that hangs a little off the wall for one that hangs on no wall, and moves it only where that helps.
- **Locked distances**: a one-click tip that would change a locked Left–Right or Head–Speakers distance now says so and changes nothing. Undoing a snapshot load or a Quick Start brings the locks of the room back, and the lock buttons show that Quick Start turns them off (one that leaves the room as it was leaves the locks on).
- **Dragging a new window or wall opening** no longer resizes the room: the handle that sizes the room moves along its wall to make way for a window, wall opening or panel there. A window or opening can also be grabbed where it is drawn, in the wall.
- **`Ctrl+Z` after Quick Start, loading a snapshot or New blank room** works at once, without a click on the plan first.
- **Rotate 90° on interior walls**: Rotate (right-click menu, the buttons and `R`) now turns an interior wall by 90°, as it says, not by 45°. For 45° and 135°, use the angle buttons in Properties.
- **Center** puts the seat, a speaker, furniture or a selection in the middle between the walls on either side of it. In an L- or U-shaped room it used the middle of the whole outline with the cutout. The "Centre" line that items snap to while they are dragged goes by the same walls.
- **Diffuser modeling & UI**: measure diffuser seat distance from the panel itself (excluding empty air gaps) and ignore disabled diffusers; note the 3 m cap when scattering starts below 500 Hz; count scattered sound in the Early reflections score only when scattering is set in the 1–4 kHz bands (and precompute speaker-to-diffuser line of sight for seat heatmaps); keep legacy wall panels covering a diffuser from masking it or double-counting, and avoid shifting the strongest specular reflection delay on tiny scattered energy; reserve `+ Basic diffuser` as a panel type name, share tolerance between diffuser detection and lowest band, and tighten ready-made diffuser name matching; stop the scattering Estimate timer when switching panel types; and refine Side-view reflection tag placement.
- **MCP previews, sync & schemas**: render diffusers distinctly from absorbers in SVG previews, keep speaker labels clear of rotated cabinets and direction arrows in SVG/PNG floor plans, show two decimal places on narrow colorbar ranges (`< 2.0`), set `show_intro` to `false` when pushing a layout to a fresh folder, honor `push_layout: true` when launching the GUI, and document the `0..1.5` scattering range and reserved panel type names (`Built-in`, `+ Basic diffuser`) in MCP schemas.
- **CI & Clippy**: fixed Clippy 1.101 lints in experiments and Windows window capture, reduced `sph-ui` dev-build memory use (disabling its empty test harness and isolating its CI build), and moved macOS CI and release runners to `macos-26`.

## [0.5.0] - 2026-12-31

### Added

- **Built-in & headless MCP server (`sweepspot --mcp` / `sweepspot-mcp`)**: new hardware-agnostic `sph-mcp` server over JSON-RPC 2.0 stdio exposing 35 tools, 9 resources, and 10 prompts for room planning, geometry and polygon editing, snapshots, measurements, crossover/subwoofer alignment, Room EQ / MSO / Mixed-Phase FIR / MIMO ART, setup sheets, CSV/WAV export, hardware profiles, DSP deployment, demo-room control, and PNG chart/floorplan image previews (documented in `docs/MCP.md`).
- **In-app 1-click MCP installer (**MCP** / `Ctrl+6`)**: automatically verifies the built-in MCP server with a live JSON-RPC handshake, detects installed AI clients (Claude Desktop, Claude Code, Cursor, OpenAI Codex CLI, VS Code, Windsurf, T3 Code), supports safe atomic backup-preserving install/update/uninstall, and displays live MCP activity.
- **Live desktop sync & file-based live reload**: AI MCP clients stay synchronized with the running SweepSpot desktop app through incremental measurement deltas, mirrored settings sync, live Planner/EQ updates, tab and view navigation, and automatic app launch or focus.
- **Experiment tracking & room-revision linking**: link measurements to frozen Room Planner revisions (with one-click **Open** and **Diff**), tag what changed (`Speakers`, `Seat`, `Furniture`, `Treatment`, `System / AVR`, `Software / EQ`), record AVR/system and software/EQ notes, pin a baseline, filter and group positions by revision or tag, and import a reference position from another `.sphs` session.
- **Square-room playbook & Compromise Ladder**: diagnose stacked room modes with a square-room action playbook, explore a 3-tier Compromise Ladder, use the Living-Room Auto-place preset, and generate shareable HTML/SVG Before/After floorplan comparison cards.
- **PipeWire filter-chain exporter**: export active EQ designs directly as ready-to-load PipeWire filter-chain `.conf` files (`export_pipewire`).
- **Measure multi-select & Sound Lab room seeding**: select multiple measurement positions for batch actions, and seed supported Sound Lab lessons directly from your active Room Planner room.

### Changed

- **Themed `Dropdown` picker**: replaced native OS `ComboBox` controls with SweepSpot's themed `Dropdown` picker across Measure, Room, and Tune views.
- **Streamlined Measure workspace**: auto-fold completed Setup steps into compact summaries, add a 1-click walk-away countdown cycle chip (`Off` / `3 s` / `5 s`), allow inline position renaming from the hero header, lay out score breakdown bars in a multi-column grid, and surface live placement guidance cards (**What to try next** and **Best of each speaker**) in the Setup rail.
- **Workspace & UI polish**: refined layouts, plots, and controls across Tune / EQ, Bass Analysis, Command Palette, Spatial views, and the Room Planner.

### Fixed

- **Scientific & mathematical audit fixes**: tightened accuracy and invariants across 3D room acoustics and OBB ray-tracing, EQ (MIMO ART, mixed-phase FIR, psychoacoustic smoothing, exports), crossover selection, 2D/3D modal FEM solvers, planner boundary/calibration/reflection/usable-room checks, and preference/ranking scoring, backed by quantitative regression tests (`scientific_audit_regressions.rs`).
- **`RefCell` borrow-safety fixes**: dropped temporary `RefCell` borrows before entering UI callbacks across Room Planner, Sound Lab, and MCP views to prevent re-entrant borrow panics.
- **CI, formatting & lint cleanup**: updated macOS CI builds to `macos-15`, cleared `clippy` lints across the workspace (including `unnecessary_lazy_evaluations`, `too_many_arguments`, `approx_constant`, and `chunks_exact_to_as_chunks`), removed unused legacy TOML installer helpers, fixed the missing `PlannerUi` match arm in `live_reload_e2e.rs`, and fixed `prepare_cards_update_tracks_all_cards_collapsed` to test with `properties_show_all = false`.

## [0.4.0] - 2026-12-26

### Added

- **Custom room shapes & interactive Wall Editor (`W`)**: shape rooms with angled walls, 45° cut corners, slanted side walls, or any custom floor plan. Start from quick templates (`1 Cut`, `Front 2`, `4 Cuts`, `Splayed`) or cut any corner at 45° in one click, drag corners and walls right on the floor plan (snapping to 45° and 90°, or hold `Alt` for any angle), split walls to add corners, delete corners, or type exact wall lengths and angles. Bass maps, early reflections, acoustic panels, doors, windows, wall openings, Measure room maps, and 3D and Side views all support custom angled walls.
- **Angled walls, furniture, openings & acoustic panels**: rotate interior partition walls, acoustic panels, soffit bass traps, doors, windows, wall openings, and furniture to 45°, 135°, or any custom angle in Properties (or press `R` to turn interior walls in 45° steps), and snap panels or openings flush against angled walls when dragging or with **Align flush to nearest angled wall**. Rotated items are accounted for in reflections, room clarity, 3D views, and Auto-place.
- **Room Setup Sheet & printable blueprint (`Ctrl+P`)**: open a complete room guide with tape-measure distances from the nearest walls for every speaker, subwoofer, and listening seat, a step-by-step move checklist (when comparing against a saved snapshot), an acoustic-treatment shopping and mounting list, your receiver and subwoofer settings, and your active EQ filters. Open it in your browser to print or save as PDF, save as an HTML sheet or scalable SVG floor plan, or copy a plain-text checklist to your clipboard (also available from Measure and `Ctrl+K`).
- **Live Tape-Measure Mode (`T`)**: show nearest-wall distances for all speakers, subwoofers, the listening seat, and acoustic panels right on the floor plan at once, along with move arrows when comparing against a saved snapshot.
- **Saved Room Snapshots & live A/B comparison**: save named room layouts, rename or reload them anytime, and pin any snapshot as **Reference A** to compare live against your current plan—showing score changes, the reference bass curve overlaid on the Bass-at-seat chart, and dashed markers with move arrows on the floor plan. After running Auto-place, a **Compare before** button on the confirmation banner lets you compare before and after in one click.
- **Measure-to-Planner room calibration**: after fitting the room model in **Measure → Room**, click **Apply calibration to Room Planner** to copy your room's measured bass decay (RT60) and smooth speaker/subwoofer bass shape back into the Room Planner. Panels, traps, walls, and windows already drawn in the plan are accounted for so damping is not double-counted, and you can toggle the measured decay and bass curve on or off separately (or clear them) under **Seats & target**. Calibrated room decay also carries into **Tune → EQ & DSP** when working from the Room Planner.
- **Interactive tip highlights & one-click fixes**: hovering over a Room Planner or Acoustics tip highlights the exact speakers, seat, furniture, blocked sightlines, reflection bounces, suggested moves on the floor plan, or problem bass frequency on the chart. Actionable tips now include a one-click fix button (with an estimated `+X pts` score gain badge) to move speakers or the seat, swap Left and Right channels, fix subwoofer wall clearance, place wall or ceiling panels, slide a rug under floor reflections, add a rug or bass trap, switch to the relevant heatmap, or jump straight to **Tune → EQ & DSP**.
- **Live EQ Before/After auditioning**: click **Audition** (or press `A`) in **Tune → EQ & DSP** to play loudness-matched pink noise (**Full** `25 Hz–16 kHz` or **Bass** `25–250 Hz`) through your active IIR filters and trims, and press `Space` to switch live between **Bypassed (Before)** and **EQ Active (After)** (press `A` or `Esc` to stop).
- **Visual multi-point microphone guide**: during 3-point L/C/R and 5-point cross measurements, a top-down seat schematic highlights completed points, pulses the active target, and shows a large move headline readable from across the room.
- **Shared Target Curve & Scoring settings**: edit your Preference curve (+dB), Room EQ plan, and Rating range from one popover shared across **Room planner**, **Measure**, and **Tune** (also searchable in `Ctrl+K`).
- **Room Quick-Start wizard**: first-time users are greeted with a quick room setup guide to enter room dimensions or pick starter sizes (`Small`, `Medium`, `Living`, `Large`), switch metric/imperial units, pick a speaker setup, choose a starting layout (`Empty room`, `Living room`, `Desk / Nearfield`, or `Bedroom`), and optionally **Build & Auto-place** in one click—reopenable anytime from the **Room** menu or `Ctrl+K`.
- **Wall construction choices**: pick **Standard**, **Concrete**, **Drywall**, or **Timber** walls under **Seats & target** so bass predictions and wall-bounce estimates reflect how rigid masonry keeps bass inside while lightweight drywall or timber walls flex and let deep bass leak out.
- **Connected spaces behind doors & wall openings**: choose what sits behind any wall opening or open door (**Free space**, **Hallway**, **Room**, **Stairwell**, or **Open plan**) in Properties so SweepSpot accounts for how much sound escapes versus how much echoes back from the adjoining space.
- **Speaker cabinet shielding in wall-bounce bass estimates**: wall-bounce bass predictions now factor in your speaker cabinet's width and height—reflecting how wider front cabinets naturally shield upper-bass reflections off nearby walls—and show the cabinet's baffle-step frequency in the Wall & floor bounce score details.

### Changed

- **Live score & bass preview while editing**: a compact sticky bar at the top of the Properties and Acoustics tabs keeps your placement score, A/B comparison change, and a live mini bass curve visible while you adjust settings, and a sticky footer gives one-click access to **Setup Sheet** and **Measure**.
- **Cleaner Room Planner sidebar, cards & floor-plan controls**: grouped Quick Setup, Setup Sheet, Import, Save, and Reset into a **Room** menu with a **Snapshots** bar right below it; tucked room shape, bay windows, ceilings, and floor covering into a collapsible **Shape & ceiling** section (auto-opened for custom rooms); sorted **Add** into **Furniture**, **Walls**, and **Treatment** tabs; moved item renaming behind a pencil button and speaker cabinet specs into a collapsible **Cabinet & axis** section; condensed the bottom floor-plan toolbar into a single row with compact **Lock** and **Rays** menus plus **Tape**; and added **Pin**, **Mute**, and delete buttons to the quick selection bar.
- **Unified Tune workspace (`Ctrl+3` / `Ctrl+4`)**: combined **Bass & Subs** and **EQ & DSP** under one top **Tune** tab with a shared source bar (**Plan / Measured** switcher, measured position picker, source jump, **Audition**, and **EQ Active / Bypass** toggle) so the EQ panel starts right at **Optimize EQ**. **Sub MSO** now appears only when a subwoofer is present (switching back to Auto PEQ otherwise), **PEQ bands** unifies the `1–16` band budget (with `3`/`5`/`7`/`10` presets and a **Strict point limit** toggle), the secondary **Diagnostics** chart and right **PEQ Points** panel start collapsed to give the main chart more room, and the export buttons are combined into one split-button menu that remembers your chosen format.
- **Smoother Measure workflow**: added a **Fine-tune with EQ →** button on Measure results (and in Next Move advice once placement is balanced), automatically collapsed the Setup column after Position 1 for all speaker setups (not just stereo), moved **Rating range** and **Sweep range** into the expandable scoring options, and refined Measure's room-decay fit continuously around the best match instead of stopping at fixed steps.
- **Title bar, navigation & neutral dark theme**: updated dark mode to a neutral charcoal palette across the app, grouped top-level navigation into **Room planner**, **Measure**, and **Tune** with live status dots and counts (measured positions and active EQ filters), moved **Sound Lab** to a **Learn** button on the right side of the title bar (`Ctrl+5`), and moved the **Colorblind-safe maps** toggle into the **Appearance** menu.
- **Automatic graphics renderer fallback**: SweepSpot prefers WGPU (needed for 3D and Side views) and falls back cleanly to OpenGL or software rendering when no compatible GPU adapter or driver is available so the 2D app still launches instead of failing at startup.
- **More complete privacy-safe debug snapshots**: debug snapshots now also anonymize Room Planner custom names, custom panel types, and room calibration provenance.
- **Sharper maps, clearer labels & steadier busy indicators**: rendered floor-plan heatmaps, standing-wave animations, and 3D standing-wave views at higher detail with smoother colors, crisp contour lines, and cleaner standing-wave nulls; placed distance and marker pills on a top layer that steers clear of speakers, furniture, and markers; and smoothed simulation busy indicators so quick updates no longer flicker.

### Fixed

- **Wall openings update bass predictions**: adding, moving, or editing a wall opening now refreshes the room-bass calculation instead of reusing an earlier cached result.
- **Quick selection bar on narrower windows**: in both 2D and 3D/Side views, the quick selection bar now wraps neatly beneath the top toolbar instead of disappearing when the window is narrow.
- **Keeping wall-mounted & angled items aligned**: resizing wall panels, openings, TVs, or soffit bass traps—or rotating multi-selected items that include angled pieces—keeps wall-mounted items flush against straight or angled walls and preserves orientations cleanly.
- **Hardware-aligned FIR convolver WAV exports**: sparse speaker layouts (such as L, R, and LFE with an unmeasured Center channel) now place each FIR filter on its real hardware channel and pass unmeasured intermediate channels through at matching latency.
- **Unicode clipboard exports on Windows**: copying EQ cheat sheets and room setup checklists now writes UTF-16 directly to the Windows clipboard so symbols (`–`, `°`, `→`) paste cleanly.
- **About window scrolling & `Esc` dismiss**: the About overlay now scrolls on shorter windows and closes when pressing `Esc`.
- **Measurement, audio & DSP reliability**: validates audio devices, level, sweep range, and sample rate between two-pass stereo+sub sweeps; locks the target position during repeat countdowns; detects changed/disconnected audio devices and falls back to supported input sample formats; preserves comparison state correctly after undoing a deleted position; archives the active session when opening another file; blocks saving during re-analysis; and guards EQ, geometry, unit parsing, and multi-point scoring against edge cases and non-finite inputs.
- **macOS release builds**: updated the automated macOS build setup so macOS release downloads build reliably.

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
