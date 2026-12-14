//! Process-wide energy policy for thin clients (the iOS app).
//!
//! The phone is a remote control for agents running elsewhere, so every
//! periodic or per-delta cost in the client scales down when the platform
//! asks it to save energy (Low Power Mode, a hot device, an inactive app).
//! Swift owns the signal (`CoreClient::set_energy_saver`); the client and the
//! mobile core read it wherever they pick a rate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SAVER: AtomicBool = AtomicBool::new(false);

/// Whether the platform asked the client to save energy.
pub fn saver() -> bool {
    SAVER.load(Ordering::Relaxed)
}

/// Turn energy saving on or off. Returns the previous value.
pub fn set_saver(on: bool) -> bool {
    SAVER.swap(on, Ordering::Relaxed)
}

/// Pick `normal` or `saving` by the current policy.
pub fn pick(normal: Duration, saving: Duration) -> Duration {
    if saver() { saving } else { normal }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_follows_the_flag() {
        let was = set_saver(false);
        assert_eq!(pick(Duration::from_millis(1), Duration::from_millis(2)), Duration::from_millis(1));
        set_saver(true);
        assert!(saver());
        assert_eq!(pick(Duration::from_millis(1), Duration::from_millis(2)), Duration::from_millis(2));
        set_saver(was);
    }
}
