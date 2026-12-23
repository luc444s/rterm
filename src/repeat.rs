//! Host-side key auto-repeat state machine.
//!
//! Wayland clients must synthesize key repeat themselves; X11 repeats are
//! normalized by enabling detectable auto-repeat so both backends share this
//! timing logic. The state machine is pure and takes a monotonic timestamp so
//! it can be unit tested without sleeping.

use crate::input::{Key, Modifiers};
use std::time::Duration;

/// Default repeat rate in events per second.
pub const DEFAULT_KEY_REPEAT: u32 = 25;

/// Delay before the first repeated event.
pub const KEY_REPEAT_DELAY: Duration = Duration::from_millis(500);

struct HeldKey {
    key: Key,
    mods: Modifiers,
    next: Duration,
}

/// Tracks the currently held key and when the next repeat event is due.
pub struct KeyRepeat {
    interval: Option<Duration>,
    delay: Duration,
    held: Vec<HeldKey>,
}

impl KeyRepeat {
    /// `rate` is events per second; `0` disables repeat.
    pub fn new(rate: u32) -> Self {
        let interval = if rate == 0 {
            None
        } else {
            let nanos = (1_000_000_000u64 / rate as u64).max(1_000_000);
            Some(Duration::from_nanos(nanos))
        };
        Self {
            interval,
            delay: KEY_REPEAT_DELAY,
            held: Vec::new(),
        }
    }

    /// Record a key press at `now`, starting a fresh repeat delay.
    pub fn press(&mut self, key: Key, mods: Modifiers, now: Duration) {
        if self.interval.is_none() {
            return;
        }
        self.held.retain(|held| held.key != key);
        self.held.push(HeldKey {
            key,
            mods,
            next: now + self.delay,
        });
    }

    /// Stop repeating `key` when it is released.
    pub fn release(&mut self, key: Key) {
        self.held.retain(|held| held.key != key);
    }

    /// Forget all held keys (focus loss, keymap change, ...).
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// Time until the next repeat event, or `None` when nothing is repeating.
    pub fn timeout(&self, now: Duration) -> Option<Duration> {
        self.held.last().map(|held| held.next.saturating_sub(now))
    }

    /// Return the key/modifiers to repeat if one is due at `now`.
    ///
    /// The next deadline advances from `now` so a long stall (suspend, debugger)
    /// does not flood the PTY with a burst of catch-up events.
    pub fn next_due(&mut self, now: Duration) -> Option<(Key, Modifiers)> {
        let interval = self.interval?;
        let held = self.held.last_mut()?;
        if now < held.next {
            return None;
        }
        held.next = now + interval;
        Some((held.key, held.mods))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn repeats_after_delay_at_configured_rate() {
        let mut repeat = KeyRepeat::new(25);
        let mods = Modifiers::new(false, false, false);
        repeat.press(Key::Down, mods, ms(0));
        assert_eq!(repeat.timeout(ms(0)), Some(ms(500)));
        assert_eq!(repeat.next_due(ms(499)), None);
        assert_eq!(repeat.next_due(ms(500)), Some((Key::Down, mods)));
        assert_eq!(repeat.timeout(ms(500)), Some(ms(40)));
        assert_eq!(repeat.next_due(ms(539)), None);
        assert_eq!(repeat.next_due(ms(540)), Some((Key::Down, mods)));
    }

    #[test]
    fn release_and_clear_stop_repeat() {
        let mut repeat = KeyRepeat::new(25);
        let mods = Modifiers::default();
        repeat.press(Key::Char('a'), mods, ms(0));
        repeat.release(Key::Char('a'));
        assert_eq!(repeat.timeout(ms(0)), None);
        assert_eq!(repeat.next_due(ms(10_000)), None);

        repeat.press(Key::Down, mods, ms(0));
        repeat.clear();
        assert_eq!(repeat.timeout(ms(0)), None);
    }

    #[test]
    fn rate_zero_disables_repeat() {
        let mut repeat = KeyRepeat::new(0);
        repeat.press(Key::Down, Modifiers::default(), ms(0));
        assert_eq!(repeat.timeout(ms(0)), None);
        assert_eq!(repeat.next_due(ms(10_000)), None);
    }

    #[test]
    fn latest_pressed_key_wins_and_catches_up_without_bursts() {
        let mut repeat = KeyRepeat::new(25);
        let mods = Modifiers::default();
        repeat.press(Key::Down, mods, ms(0));
        repeat.press(Key::Up, mods, ms(100));
        assert_eq!(repeat.timeout(ms(100)), Some(ms(500)));
        assert_eq!(repeat.next_due(ms(10_000)), Some((Key::Up, mods)));
        assert_eq!(repeat.timeout(ms(10_000)), Some(ms(40)));
        repeat.release(Key::Up);
        assert!(matches!(repeat.next_due(ms(10_000)), Some((Key::Down, _))));
    }
}
