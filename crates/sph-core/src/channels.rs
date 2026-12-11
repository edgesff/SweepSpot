//! Output channels: human-readable names and the *role* each speaker plays in the system.
//!
//! Channel order differs per platform for >2 channels: Windows (WAVEFORMATEXTENSIBLE) and
//! macOS use FL FR FC LFE BL BR SL SR, while ALSA uses FL FR RL RR FC LFE SL SR. Names are a
//! best guess, so they are always shown together with the channel number, and every role can
//! be changed by the user (a 4-channel interface may drive L, R and two subwoofers).
//!
//! The role decides how a speaker is analysed:
//! - **mirror pairs** (Left/Right, Surround L/R, Rear L/R) are checked for symmetry;
//! - the **front pair** plays the stereo bass *together*, so its coherent sum is what the
//!   listener hears below ~150 Hz (see [`crate::sum`]);
//! - **subwoofers** are never the timing reference, are low-passed by the virtual crossover
//!   and get delay / polarity / level suggestions for integrating with the mains.

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
const MULTI: [&str; 8] =
    ["Front Left", "Front Right", "Rear Left", "Rear Right", "Center", "LFE / Sub", "Side Left", "Side Right"];
#[cfg(not(target_os = "linux"))]
const MULTI: [&str; 8] =
    ["Front Left", "Front Right", "Center", "LFE / Sub", "Rear Left", "Rear Right", "Side Left", "Side Right"];

/// What a speaker is in the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    Left,
    Right,
    Center,
    Sub,
    SurroundLeft,
    SurroundRight,
    RearLeft,
    RearRight,
    /// Full-range speaker without a stereo partner (e.g. a single mono speaker).
    Other,
}

impl Role {
    /// Every role, in the order a role picker lists them.
    pub const ALL: [Role; 9] = [
        Role::Left,
        Role::Right,
        Role::Center,
        Role::Sub,
        Role::SurroundLeft,
        Role::SurroundRight,
        Role::RearLeft,
        Role::RearRight,
        Role::Other,
    ];

    pub fn index(self) -> usize {
        Role::ALL.iter().position(|r| *r == self).unwrap_or(8)
    }

    pub fn from_index(i: i32) -> Role {
        Role::ALL.get(i.max(0) as usize).copied().unwrap_or(Role::Other)
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Left => "Left",
            Role::Right => "Right",
            Role::Center => "Center",
            Role::Sub => "Subwoofer",
            Role::SurroundLeft => "Surround L",
            Role::SurroundRight => "Surround R",
            Role::RearLeft => "Rear L",
            Role::RearRight => "Rear R",
            Role::Other => "Full range",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Role::Left => "L",
            Role::Right => "R",
            Role::Center => "C",
            Role::Sub => "Sub",
            Role::SurroundLeft => "SL",
            Role::SurroundRight => "SR",
            Role::RearLeft => "RL",
            Role::RearRight => "RR",
            Role::Other => "FR",
        }
    }

    pub fn is_sub(self) -> bool {
        self == Role::Sub
    }

    /// The other speaker of a mirror pair, if this role has one.
    pub fn mirror(self) -> Option<Role> {
        match self {
            Role::Left => Some(Role::Right),
            Role::Right => Some(Role::Left),
            Role::SurroundLeft => Some(Role::SurroundRight),
            Role::SurroundRight => Some(Role::SurroundLeft),
            Role::RearLeft => Some(Role::RearRight),
            Role::RearRight => Some(Role::RearLeft),
            _ => None,
        }
    }

    /// The left-hand member of a mirror pair (pairs are reported left first).
    pub fn is_left_side(self) -> bool {
        matches!(self, Role::Left | Role::SurroundLeft | Role::RearLeft)
    }

    /// Name of the pair this role belongs to.
    pub fn pair_name(self) -> Option<&'static str> {
        match self {
            Role::Left | Role::Right => Some("Front L/R"),
            Role::SurroundLeft | Role::SurroundRight => Some("Surround L/R"),
            Role::RearLeft | Role::RearRight => Some("Rear L/R"),
            _ => None,
        }
    }
}

/// Display label for channel `index` (0-based) of a device with `total` channels.
pub fn channel_label(index: usize, total: usize) -> String {
    match total {
        1 => "Mono".to_string(),
        2 => if index == 0 { "Left" } else { "Right" }.to_string(),
        _ => match MULTI.get(index) {
            Some(name) => format!("Ch {} · {}", index + 1, name),
            None => format!("Ch {}", index + 1),
        },
    }
}

/// The role a channel most likely has, from the platform's channel order.
pub fn default_role(index: usize, total: usize) -> Role {
    match total {
        0 | 1 => Role::Other,
        2 => {
            if index == 0 {
                Role::Left
            } else {
                Role::Right
            }
        }
        _ => match MULTI.get(index).copied() {
            Some("Front Left") => Role::Left,
            Some("Front Right") => Role::Right,
            Some("Center") => Role::Center,
            Some("LFE / Sub") => Role::Sub,
            Some("Rear Left") => Role::RearLeft,
            Some("Rear Right") => Role::RearRight,
            Some("Side Left") => Role::SurroundLeft,
            Some("Side Right") => Role::SurroundRight,
            _ => Role::Other,
        },
    }
}

/// Display label of a channel with an explicit role: the role name, plus the channel number
/// when the device has more than two channels (so "Subwoofer · Ch 4").
pub fn role_label(index: usize, total: usize, role: Role) -> String {
    if total <= 2 && role == default_role(index, total) {
        return channel_label(index, total);
    }
    format!("{} · Ch {}", role.name(), index + 1)
}

/// Whether a label looks like a subwoofer / LFE channel.
pub fn is_sub_label(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    l.contains("lfe") || l.contains("sub")
}

/// Roles for `total` channels, using `overrides` (channel → role) where given.
pub fn roles_for(total: usize, overrides: &std::collections::BTreeMap<usize, Role>) -> Vec<Role> {
    (0..total).map(|ch| overrides.get(&ch).copied().unwrap_or_else(|| default_role(ch, total))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_labels() {
        assert_eq!(channel_label(0, 2), "Left");
        assert_eq!(channel_label(1, 2), "Right");
        assert!(channel_label(9, 10).starts_with("Ch 10"));
        assert!(is_sub_label("Ch 4 · LFE / Sub"));
        assert!(!is_sub_label("Left"));
    }

    #[test]
    fn roles() {
        assert_eq!(default_role(0, 2), Role::Left);
        assert_eq!(default_role(1, 2), Role::Right);
        assert_eq!(default_role(0, 1), Role::Other);
        let six: Vec<Role> = (0..6).map(|c| default_role(c, 6)).collect();
        assert_eq!(six.iter().filter(|r| r.is_sub()).count(), 1);
        assert_eq!(Role::Left.mirror(), Some(Role::Right));
        assert_eq!(Role::Sub.mirror(), None);
        for r in Role::ALL {
            assert_eq!(Role::from_index(r.index() as i32), r);
        }
        assert_eq!(role_label(0, 2, Role::Left), "Left");
        assert_eq!(role_label(1, 2, Role::Sub), "Subwoofer · Ch 2");
    }
}
