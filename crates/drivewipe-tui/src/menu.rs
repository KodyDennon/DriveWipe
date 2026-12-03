//! The main menu's entries, in one place, so the screen that draws them and
//! the keys that open them cannot drift apart.

/// An entry on the main menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuItem {
    Wipe,
    Health,
    #[cfg(feature = "drive-tools")]
    Clone,
    #[cfg(feature = "drive-tools")]
    Partitions,
    Forensic,
    Settings,
    #[cfg(all(feature = "live", target_os = "linux"))]
    LiveDashboard,
    #[cfg(all(feature = "live", target_os = "linux"))]
    HpaDco,
    #[cfg(all(feature = "live", target_os = "linux"))]
    AtaSecurity,
    #[cfg(all(feature = "live", target_os = "linux"))]
    KernelModule,
    Quit,
}

impl MenuItem {
    /// The menu, in display order. Live-image tools appear only in live mode.
    pub fn all(live_mode: bool) -> Vec<Self> {
        let mut items = vec![Self::Wipe, Self::Health];
        #[cfg(feature = "drive-tools")]
        items.extend([Self::Clone, Self::Partitions]);
        items.extend([Self::Forensic, Self::Settings]);
        #[cfg(all(feature = "live", target_os = "linux"))]
        if live_mode {
            items.extend([
                Self::LiveDashboard,
                Self::HpaDco,
                Self::AtaSecurity,
                Self::KernelModule,
            ]);
        }
        #[cfg(not(all(feature = "live", target_os = "linux")))]
        let _ = live_mode;
        items.push(Self::Quit);
        items
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wipe => "Secure Wipe",
            Self::Health => "Drive Health",
            #[cfg(feature = "drive-tools")]
            Self::Clone => "Drive Clone",
            #[cfg(feature = "drive-tools")]
            Self::Partitions => "Partition Manager",
            Self::Forensic => "Forensic Analysis",
            Self::Settings => "Settings",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::LiveDashboard => "Live Dashboard",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::HpaDco => "HPA/DCO Manager",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::AtaSecurity => "ATA Security",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::KernelModule => "Kernel Module",
            Self::Quit => "Quit",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Wipe => "Sanitize drives to NIST SP 800-88 Clear or Purge",
            Self::Health => "SMART data, NVMe health logs, benchmarks",
            #[cfg(feature = "drive-tools")]
            Self::Clone => "Block-level or partition-aware cloning",
            #[cfg(feature = "drive-tools")]
            Self::Partitions => "View and manage drive partitions",
            Self::Forensic => "Entropy analysis, signature scanning",
            Self::Settings => "Configure application preferences",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::LiveDashboard => "System overview, drives, HPA/DCO summary",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::HpaDco => "Detect and remove hidden areas",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::AtaSecurity => "Security state, freeze/unfreeze drives",
            #[cfg(all(feature = "live", target_os = "linux"))]
            Self::KernelModule => "Module status and capabilities",
            Self::Quit => "Exit DriveWipe",
        }
    }

    /// Whether the entry belongs to the live image (drawn in its accent).
    pub fn is_live(self) -> bool {
        #[cfg(all(feature = "live", target_os = "linux"))]
        if matches!(
            self,
            Self::LiveDashboard | Self::HpaDco | Self::AtaSecurity | Self::KernelModule
        ) {
            return true;
        }
        false
    }

    /// The letter that opens the entry from anywhere on the menu.
    pub fn letter(self) -> Option<char> {
        match self {
            Self::Wipe => Some('w'),
            Self::Health => Some('h'),
            #[cfg(feature = "drive-tools")]
            Self::Clone => Some('c'),
            #[cfg(feature = "drive-tools")]
            Self::Partitions => Some('p'),
            Self::Forensic => Some('f'),
            Self::Settings => Some('s'),
            Self::Quit => Some('q'),
            #[cfg(all(feature = "live", target_os = "linux"))]
            _ => None,
        }
    }
}

/// The digit shown beside the entry at `index`: 1-9, then 0 for the tenth.
/// Quit is shown as `q` instead.
pub fn digit_for(index: usize) -> Option<char> {
    match index {
        0..=8 => char::from_digit(index as u32 + 1, 10),
        9 => Some('0'),
        _ => None,
    }
}

/// The entry index a digit key selects.
pub fn index_for_digit(c: char) -> Option<usize> {
    match c.to_digit(10)? {
        0 => Some(9),
        d => Some(d as usize - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_has_a_digit_that_selects_it() {
        for live in [false, true] {
            let items = MenuItem::all(live);
            assert!(items.len() <= 11, "more entries than keys: {items:?}");
            for (i, item) in items.iter().enumerate() {
                if *item == MenuItem::Quit {
                    continue;
                }
                let d = digit_for(i).expect("entry without a digit");
                assert_eq!(index_for_digit(d), Some(i), "{item:?}");
            }
        }
    }

    #[test]
    fn quit_is_last_and_letters_are_unique() {
        for live in [false, true] {
            let items = MenuItem::all(live);
            assert_eq!(items.last(), Some(&MenuItem::Quit));
            let mut letters: Vec<char> = items.iter().filter_map(|i| i.letter()).collect();
            let n = letters.len();
            letters.sort_unstable();
            letters.dedup();
            assert_eq!(letters.len(), n, "duplicate letter in {items:?}");
        }
    }

    #[test]
    fn drive_tools_appear_only_when_built_in() {
        let labels: Vec<&str> = MenuItem::all(false).iter().map(|i| i.label()).collect();
        assert_eq!(
            labels.contains(&"Drive Clone"),
            cfg!(feature = "drive-tools"),
            "{labels:?}"
        );
        assert_eq!(
            labels.contains(&"Partition Manager"),
            cfg!(feature = "drive-tools"),
            "{labels:?}"
        );
    }
}
