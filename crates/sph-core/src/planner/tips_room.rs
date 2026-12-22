//! Reflection, treatment, open-door, preference-curve, and room-proportion diagnosis tips.

use super::*;
use crate::room::RoomDims;
use crate::units::len;

pub(super) fn tip_reflections_and_room(
    layout: &Layout,
    room: RoomDims,
    scores: &Scores,
    reflections: &[Reflection],
    floor_reflections: &[FloorReflection],
    ceiling_reflections: &[CeilingReflection],
    items: &mut Vec<(f64, Tip)>,
) {
    let early: Vec<&Reflection> = reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS).collect();
    let strong = |r: &Reflection| r.level_db > EARLY_REFLECTION_DB;
    // A reflection a panel already covers gets no second panel, also when that panel absorbs
    // too little to treat it.
    if let Some(r) = early.iter().filter(|r| strong(r) && !r.covered).max_by(|a, b| a.level_db.total_cmp(&b.level_db)) {
        let rel_phrase = if r.level_db <= -0.5 {
            format!("{:.0} dB below the direct sound", -r.level_db)
        } else if r.level_db >= 0.5 {
            format!("{:.0} dB above the direct sound", r.level_db)
        } else {
            "as loud as the direct sound".to_string()
        };
        items.push((
            if r.level_db > -5.0 && r.delay_ms < 5.0 { 52.0 } else { 34.0 },
            Tip::new(
                TipKind::Info,
                format!(
                    "The {} reflects {} {rel_phrase}, {:.1} ms late. A panel at its marker reduces it.",
                    wall_name(r.wall),
                    speaker_phrase(layout, r.speaker),
                    r.delay_ms,
                ),
                "ITU-R BS.1116 asks critical listening rooms for reflections within 15 ms to be at least 10 dB below \
                 the direct sound. Absorbing it sharpens the image and centre; lateral reflections also widen the \
                 apparent source, so treating it is optional. Most untreated rooms miss the criterion by a few dB.",
            )
            .with_topic(LabTopic::EarlyReflections),
        ));
    } else if !early.is_empty() && early.iter().any(|r| r.treated) && !early.iter().any(|r| strong(r)) {
        items.push((
            36.0,
            Tip::new(
                TipKind::Good,
                "Early side-wall reflections are ≥ 10 dB below the direct sound (ITU-R BS.1116).",
                "Panels sharpen the image and centre; the bass is unchanged.",
            )
            .with_topic(LabTopic::EarlyReflections),
        ));
    }

    if layout.objects.iter().any(|o| !o.disabled && o.kind == ObjectKind::Rug) {
        let front: Vec<&FloorReflection> =
            floor_reflections.iter().filter(|f| is_front_main(layout.speakers[f.speaker].role)).collect();
        // On a covering that softens them as a rug does, a rug adds next to nothing there.
        let carpet_treats = layout.floor_covering.treats_floor_reflection();
        if !front.is_empty() && front.iter().all(|f| f.on_rug) && !carpet_treats {
            items.push((
                40.0,
                Tip::new(
                    TipKind::Good,
                    "The rug covers the front speakers' floor reflections.",
                    "It softens them in the mids and treble; the bass is unchanged.",
                )
                .with_topic(LabTopic::WhyRugsMissBass),
            ));
        } else if let Some(off) = front.iter().find(|f| !f.treated) {
            // Not on a carpet that softens them wherever they land.
            items.push((
                46.0,
                Tip::new(
                    TipKind::Info,
                    format!(
                        "The {}'s floor reflection is off the rug. Move the rug under its marker.",
                        layout.speakers[off.speaker].role.name()
                    ),
                    format!(
                        "It lands {} from the front wall, {} from the left wall. A rug there softens that reflection in \
                         the mids and treble.",
                        len(off.y - layout.room.main_box()[1]),
                        len(off.x - layout.room.main_box()[0])
                    ),
                )
                .with_topic(LabTopic::WhyRugsMissBass),
            ));
        }
    }

    // Below every other tip: it is shown where there is room for it and never takes the place
    // of another.
    let bare = ceiling_reflections
        .iter()
        .filter(|c| !c.covered && c.delay_ms <= EARLY_REFLECTION_MS && is_front_main(layout.speakers[c.speaker].role))
        .min_by(|a, b| a.delay_ms.total_cmp(&b.delay_ms));
    if let Some(c) = bare {
        items.push((
            28.0,
            Tip::new(
                TipKind::Info,
                format!(
                    "The {}'s ceiling reflection is untreated, {:.1} ms late. A ceiling panel at its marker reduces it.",
                    layout.speakers[c.speaker].role.name(),
                    c.delay_ms,
                ),
                format!(
                    "It lands {} from the front wall, {} from the left wall. A panel hung there absorbs that \
                     reflection in the mids and treble; an air gap above the panel extends it lower.",
                    len(c.y - layout.room.main_box()[1]),
                    len(c.x - layout.room.main_box()[0])
                ),
            )
            .with_topic(LabTopic::PanelAirGap),
        ));
    }

    if crate::openings::any_open_door(layout.room, &layout.objects) {
        let has_opening = layout
            .objects
            .iter()
            .any(|o| o.kind == ObjectKind::Opening && crate::openings::wall_opening_wall(layout.room, o).is_some());
        let headline = if has_opening {
            "An open door or wall opening lets sound out into the next room: shorter echo, a little less bass ringing."
        } else {
            "An open door lets sound out into the next room: shorter echo, a little less bass ringing."
        };
        items.push((
            45.0,
            Tip::new(
                TipKind::Info,
                headline,
                "The bass prediction with an open doorway or wall opening is a rough guide: the opening is counted \
                 as a perfect absorber, but the room behind it changes the bass modes in ways this model does not \
                 include. Measure with the opening as it will be when you listen.",
            )
            .with_topic(LabTopic::DoorsGlassDrapes),
        ));
    }

    if scores.bass_band.is_some() && scores.bass >= 80.0 {
        let shelf = layout.bass_shelf_db.clamp(0.0, 10.0);
        items.push((
            38.0,
            Tip::new(
                TipKind::Good,
                format!("Bass tracks your +{shelf:.0} dB preference curve within ±{:.1} dB.", scores.rough_db),
                "",
            )
            .with_topic(LabTopic::HouseCurveVolume),
        ));
    }

    if let Some((hz, a, b)) = coincident_axial_modes(room) {
        let name = |n: [u32; 3]| mode_label(n).to_lowercase();
        items.push((
            40.0,
            Tip::new(
                TipKind::Info,
                format!("The room's proportions stack two modes near {hz:.0} Hz."),
                format!(
                    "The {} and the {} coincide: a stronger, longer-ringing resonance. Placement can't move it; the \
                     Standing waves map at {hz:.0} Hz shows where it is weakest.",
                    name(a),
                    name(b)
                ),
            )
            .with_topic(LabTopic::RoomRatios),
        ));
    }
}
