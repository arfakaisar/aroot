//! Why Windows refuses to switch a radio (Wi‑Fi, Bluetooth), and what the panel and System
//! Settings say about it. The switching itself is `controls::radio_set`.

use windows::Devices::Radios::{RadioAccessStatus, RadioState};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

/// Airplane mode: the default value (1 = on) the radio management service keeps here. Not
/// documented, only read, and only to explain a refusal: without it the note just says less.
const AIRPLANE_KEY: &str = "SYSTEM\\CurrentControlSet\\Control\\RadioManagement\\SystemRadioState";

/// What stopped a switch, as far as Windows tells.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    Airplane,
    /// Privacy & Security > Radios is off.
    Privacy,
    /// The system said no: a policy, or an account without the right.
    Policy,
    /// The firmware or a switch on the PC holds the radio off.
    AdapterOff,
    /// The adapter is gone (unplugged, disabled).
    NoAdapter,
    Unknown,
}

/// A switch Windows refused: what was asked, and why not.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Refusal {
    pub wifi: bool,
    /// The state that was asked for.
    pub on: bool,
    pub why: Why,
}

impl Refusal {
    /// The note under the switch.
    pub fn text(self) -> String {
        let name = if self.wifi { "Wi‑Fi" } else { "Bluetooth" };
        let verb = if self.on { "turn on" } else { "turn off" };
        match self.why {
            Why::Airplane => format!("Couldn’t {verb} {name}. Airplane mode is on."),
            Why::Privacy => format!("Couldn’t {verb} {name}. Windows’ privacy settings don’t let apps control it."),
            Why::Policy => format!("Couldn’t {verb} {name}. Windows doesn’t allow it on this account."),
            Why::AdapterOff => format!("Couldn’t {verb} {name}. Its adapter is turned off by a switch or key on this PC."),
            Why::NoAdapter => format!("Couldn’t {verb} {name}. Its adapter is off or unplugged."),
            Why::Unknown => format!("Couldn’t {verb} {name}."),
        }
    }

    /// Windows' page for it ("Open Settings…"): the privacy page, else the one with airplane
    /// mode and both radios' own switches.
    pub fn page(self) -> &'static str {
        match self.why {
            Why::Privacy => "ms-settings:privacy-radios",
            _ => "ms-settings:network-airplanemode",
        }
    }

    /// The radio went where it was asked to go after all: nothing left to say.
    pub fn solved_by(self, on: bool) -> bool {
        self.on == on
    }
}

/// The reason behind Windows' answer (`None` = it gave none in time). Pure: unit tested.
/// Airplane mode and the hardware only explain a radio that stays off.
pub fn why(on: bool, status: Option<RadioAccessStatus>, state: Option<RadioState>, airplane: bool) -> Why {
    if status == Some(RadioAccessStatus::DeniedByUser) {
        Why::Privacy
    } else if on && airplane {
        Why::Airplane
    } else if on && state == Some(RadioState::Disabled) {
        Why::AdapterOff
    } else if status == Some(RadioAccessStatus::DeniedBySystem) {
        Why::Policy
    } else {
        Why::Unknown
    }
}

/// Airplane mode is on (false when Windows doesn't say).
pub fn airplane() -> bool {
    super::reg::dword(HKEY_LOCAL_MACHINE, AIRPLANE_KEY, "") == Some(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_windows_gives() {
        let (user, system) = (Some(RadioAccessStatus::DeniedByUser), Some(RadioAccessStatus::DeniedBySystem));
        let (off, dead) = (Some(RadioState::Off), Some(RadioState::Disabled));
        assert_eq!(why(true, user, off, false), Why::Privacy);
        assert_eq!(why(true, user, off, true), Why::Privacy);
        assert_eq!(why(true, system, off, true), Why::Airplane);
        assert_eq!(why(true, system, dead, false), Why::AdapterOff);
        assert_eq!(why(true, system, off, false), Why::Policy);
        assert_eq!(why(true, None, off, false), Why::Unknown);
        assert_eq!(why(true, Some(RadioAccessStatus::Unspecified), None, false), Why::Unknown);
        // Turning off: neither airplane mode nor a dead adapter is the reason.
        assert_eq!(why(false, None, dead, true), Why::Unknown);
        assert_eq!(why(false, system, Some(RadioState::On), true), Why::Policy);
    }

    #[test]
    fn notes_name_the_radio_and_the_direction() {
        let all = [Why::Airplane, Why::Privacy, Why::Policy, Why::AdapterOff, Why::NoAdapter, Why::Unknown];
        for why in all {
            let t = Refusal { wifi: false, on: true, why }.text();
            assert!(t.starts_with("Couldn’t turn on Bluetooth."), "{t}");
            let t = Refusal { wifi: true, on: false, why }.text();
            assert!(t.starts_with("Couldn’t turn off Wi‑Fi."), "{t}");
        }
        assert_eq!(Refusal { wifi: true, on: true, why: Why::Privacy }.page(), "ms-settings:privacy-radios");
        // Windows' own pages: never one Aroot's System Settings answers (it has the same switch).
        for why in all {
            assert!(crate::ui::settings::catalog::pane_for_uri(Refusal { wifi: true, on: true, why }.page()).is_none());
        }
    }

    #[test]
    fn a_note_ends_when_the_radio_follows() {
        let r = Refusal { wifi: false, on: true, why: Why::Airplane };
        assert!(r.solved_by(true) && !r.solved_by(false));
    }
}
