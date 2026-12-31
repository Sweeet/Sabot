//! Where the scroll bar's handle is, and which lines a place on the bar stands for. Lengths are in
//! pixels from the top of the bar.

/// Small enough to leave room to move, and large enough to grab.
const MIN_HANDLE: f32 = 24.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollbar {
    height: f32,
    rows: usize,
    history: usize,
}

impl Scrollbar {
    /// `None` when there is nothing to scroll, or no room for a bar.
    pub fn new(height: f32, rows: usize, history: usize) -> Option<Self> {
        (history > 0 && height > MIN_HANDLE).then_some(Self {
            height,
            rows,
            history,
        })
    }

    pub fn handle_height(&self) -> f32 {
        let visible = self.rows as f32 / (self.rows + self.history) as f32;
        (self.height * visible).max(MIN_HANDLE)
    }

    /// The top of the handle when the view is `offset` lines above the newest one.
    pub fn handle_top(&self, offset: usize) -> f32 {
        let above = self.history.saturating_sub(offset);
        self.room() * above as f32 / self.history as f32
    }

    /// The opposite of [`Scrollbar::handle_top`]. Outside the bar, it gives the nearest end.
    pub fn offset_at(&self, handle_top: f32) -> usize {
        let above = (handle_top / self.room()).clamp(0., 1.);
        self.history - (above * self.history as f32).round() as usize
    }

    /// How far the handle can move.
    fn room(&self) -> f32 {
        self.height - self.handle_height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handle_reaches_both_ends() {
        for history in [1, 40, 128_000] {
            let bar = Scrollbar::new(600., 40, history).unwrap();
            assert_eq!(bar.handle_top(history), 0.);
            assert_eq!(bar.handle_top(0) + bar.handle_height(), 600.);
            assert_eq!(bar.offset_at(-50.), history);
            assert_eq!(bar.offset_at(0.), history);
            assert_eq!(bar.offset_at(bar.handle_top(0)), 0);
            assert_eq!(bar.offset_at(9999.), 0);
        }
    }

    #[test]
    fn the_handle_shows_how_much_is_visible() {
        let bar = Scrollbar::new(600., 40, 40).unwrap();
        assert_eq!(bar.handle_height(), 300.);
        assert_eq!(bar.offset_at(150.), 20);
        // A long history still leaves something to grab.
        let bar = Scrollbar::new(600., 40, 128_000).unwrap();
        assert_eq!(bar.handle_height(), MIN_HANDLE);
    }

    #[test]
    fn there_is_no_bar_without_history_or_room() {
        assert_eq!(Scrollbar::new(600., 40, 0), None);
        assert_eq!(Scrollbar::new(10., 1, 100), None);
    }
}
