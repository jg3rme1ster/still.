//! Pure tray presentation state: native geometry and timing are supplied by
//! desktop.rs, which makes these transitions testable without a GUI runtime.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presentation {
    #[default]
    Hidden,
    Preview,
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Preview,
    Pin,
    Hide,
}

#[derive(Default)]
pub struct HoverState {
    pub presentation: Presentation,
    pub generation: u64,
    over_tray: bool,
    suppressed: bool,
    outside_since: Option<Instant>,
}

impl HoverState {
    pub fn enter(&mut self) -> Action {
        self.over_tray = true;
        self.outside_since = None;
        if self.presentation == Presentation::Hidden && !self.suppressed {
            self.presentation = Presentation::Preview;
            self.generation = self.generation.wrapping_add(1);
            Action::Preview
        } else {
            Action::None
        }
    }

    pub fn leave(&mut self) {
        self.over_tray = false;
        self.suppressed = false;
    }

    pub fn pin(&mut self) {
        self.presentation = Presentation::Pinned;
        self.outside_since = None;
        self.suppressed = false;
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn hide(&mut self, explicit: bool) {
        self.presentation = Presentation::Hidden;
        self.outside_since = None;
        self.suppressed = explicit && self.over_tray;
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn click(&mut self) -> Action {
        self.over_tray = true;
        if self.presentation == Presentation::Pinned {
            self.hide(true);
            Action::Hide
        } else {
            self.pin();
            Action::Pin
        }
    }

    #[cfg(test)]
    pub fn preview_generation(&self, generation: u64) -> bool {
        self.presentation == Presentation::Preview && self.generation == generation
    }

    pub fn sample(&mut self, over_tray: bool, over_window: bool, now: Instant) -> Action {
        self.over_tray = over_tray;
        if !over_tray {
            self.suppressed = false;
        }
        // Polling repairs a missed Leave even while hidden. Coordinates alone
        // cannot prove the tray is uncovered, so only native Enter/Move events
        // may open a preview through enter().
        if self.presentation != Presentation::Preview {
            return Action::None;
        }
        if over_tray || over_window {
            self.outside_since = None;
            return Action::None;
        }
        let since = *self.outside_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= Duration::from_millis(400) {
            self.hide(false);
            Action::Hide
        } else {
            Action::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_coordinates_alone_never_open_a_hidden_window() {
        let mut state = HoverState::default();
        let start = Instant::now();
        assert_eq!(state.sample(false, false, start), Action::None);
        let generation = state.generation;
        assert_eq!(state.sample(true, false, start), Action::None);
        assert_eq!(
            state.sample(true, true, start + Duration::from_secs(10)),
            Action::None
        );
        assert_eq!(state.presentation, Presentation::Hidden);
        assert_eq!(state.generation, generation);
        assert_eq!(state.enter(), Action::Preview);
    }

    #[test]
    fn click_hide_stays_suppressed_until_cursor_really_leaves_without_leave_event() {
        let mut state = HoverState::default();
        let start = Instant::now();
        assert_eq!(state.enter(), Action::Preview);
        assert_eq!(state.click(), Action::Pin);
        assert_eq!(state.click(), Action::Hide);
        let generation = state.generation;
        assert_eq!(state.sample(true, false, start), Action::None);
        assert_eq!(
            state.sample(true, true, start + Duration::from_secs(10)),
            Action::None
        );
        assert_eq!(state.enter(), Action::None);
        assert_eq!(state.presentation, Presentation::Hidden);
        assert_eq!(state.generation, generation);

        assert_eq!(
            state.sample(false, false, start + Duration::from_secs(11)),
            Action::None
        );
        assert_eq!(state.presentation, Presentation::Hidden);
        assert_eq!(
            state.sample(true, false, start + Duration::from_secs(12)),
            Action::None
        );
        assert_eq!(state.enter(), Action::Preview);
    }

    #[test]
    fn continuous_cursor_sampling_never_opens_or_hides_a_pinned_window() {
        let mut state = HoverState::default();
        state.pin();
        let generation = state.generation;
        let start = Instant::now();
        for (index, (over_tray, over_window)) in
            [(true, false), (false, false), (false, true), (true, false)]
                .into_iter()
                .enumerate()
        {
            assert_eq!(
                state.sample(
                    over_tray,
                    over_window,
                    start + Duration::from_secs(index as u64)
                ),
                Action::None
            );
            assert_eq!(state.presentation, Presentation::Pinned);
            assert_eq!(state.generation, generation);
        }
    }

    #[test]
    fn pointer_can_cross_gap_into_preview_and_leave_later() {
        let mut state = HoverState::default();
        let start = Instant::now();
        assert_eq!(state.enter(), Action::Preview);
        state.leave();
        assert_eq!(state.sample(false, false, start), Action::None);
        assert_eq!(
            state.sample(false, false, start + Duration::from_millis(399)),
            Action::None
        );
        assert_eq!(
            state.sample(false, true, start + Duration::from_millis(400)),
            Action::None
        );
        assert_eq!(
            state.sample(false, false, start + Duration::from_secs(2)),
            Action::None
        );
        assert_eq!(
            state.sample(false, false, start + Duration::from_millis(2400)),
            Action::Hide
        );
    }

    #[test]
    fn clicking_preview_pins_and_clicking_again_suppresses_hover() {
        let mut state = HoverState::default();
        assert_eq!(state.enter(), Action::Preview);
        assert_eq!(state.click(), Action::Pin);
        assert_eq!(state.sample(false, false, Instant::now()), Action::None);
        assert_eq!(state.click(), Action::Hide);
        assert_eq!(state.enter(), Action::None);
        assert_eq!(state.enter(), Action::None);
        state.leave();
        assert_eq!(state.enter(), Action::Preview);
    }

    #[test]
    fn explicit_open_stays_pinned_and_invalidates_old_hover_timer() {
        let mut state = HoverState::default();
        state.enter();
        let old_generation = state.generation;
        state.pin();
        assert!(!state.preview_generation(old_generation));
        let now = Instant::now();
        assert_eq!(state.sample(false, false, now), Action::None);
        assert_eq!(
            state.sample(false, false, now + Duration::from_secs(30)),
            Action::None
        );
        assert_eq!(state.presentation, Presentation::Pinned);
    }

    #[test]
    fn close_from_surface_allows_next_real_tray_entry() {
        let mut state = HoverState::default();
        state.enter();
        state.leave();
        state.hide(true);
        assert_eq!(state.enter(), Action::Preview);
    }

    #[test]
    fn icon_reentry_cancels_pending_hide_and_click_can_reopen() {
        let mut state = HoverState::default();
        let now = Instant::now();
        state.enter();
        state.sample(false, false, now);
        assert_eq!(state.enter(), Action::None);
        assert_eq!(
            state.sample(true, false, now + Duration::from_secs(1)),
            Action::None
        );
        state.pin();
        assert_eq!(state.click(), Action::Hide);
        assert_eq!(state.click(), Action::Pin);
    }
}
