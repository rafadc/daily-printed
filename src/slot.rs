//! Slots: the fixed box each section gets on its page. A slot has a size (a share of the page's
//! content height) and a width (the full page or one of two columns). A page's sections must fit
//! in it; [`plan`] places them and says how much of the page they use.

use serde::{Deserialize, Serialize};

/// Share of the page's content height. Counted in twelfths so sums stay exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Quarter,
    Third,
    Half,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Width {
    Full,
    Half,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub size: Size,
    pub width: Width,
}

/// The whole page in [`Size::twelfths`].
pub const PAGE: u32 = 12;

impl Size {
    pub const ALL: [Size; 4] = [Size::Quarter, Size::Third, Size::Half, Size::Full];

    pub fn twelfths(self) -> u32 {
        match self {
            Size::Quarter => 3,
            Size::Third => 4,
            Size::Half => 6,
            Size::Full => 12,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Size::Quarter => "quarter",
            Size::Third => "third",
            Size::Half => "half",
            Size::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Size> {
        Size::ALL.into_iter().find(|v| v.name() == s)
    }
}

impl Width {
    pub fn name(self) -> &'static str {
        match self {
            Width::Full => "full",
            Width::Half => "half",
        }
    }

    pub fn parse(s: &str) -> Option<Width> {
        [Width::Full, Width::Half].into_iter().find(|v| v.name() == s)
    }
}

impl Slot {
    pub const fn new(size: Size, width: Width) -> Self {
        Self { size, width }
    }

    /// The whole page, full width: what a section gets when nothing else says otherwise.
    pub const PAGE: Slot = Slot::new(Size::Full, Width::Full);
}

/// Where a section goes on its page, in twelfths of the content height from the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub top: u32,
    /// `None` spans the page; `Some(0)` / `Some(1)` is the left / right column.
    pub column: Option<usize>,
    pub slot: Slot,
}

impl Place {
    pub fn bottom(&self) -> u32 {
        self.top + self.slot.size.twelfths()
    }
}

/// Place a page's sections in order. Full-width sections stack down the page. A run of
/// half-width sections between them forms a band of two columns: each one goes to the shorter
/// column, and the band is as tall as its taller column. Returns the places and the height used;
/// the page fits when that is at most [`PAGE`].
pub fn plan(slots: &[Slot]) -> (Vec<Place>, u32) {
    let mut out = Vec::with_capacity(slots.len());
    let (mut y, mut cols) = (0, [0u32; 2]);
    for &slot in slots {
        match slot.width {
            Width::Full => {
                y += cols[0].max(cols[1]);
                cols = [0, 0];
                out.push(Place { top: y, column: None, slot });
                y += slot.size.twelfths();
            }
            Width::Half => {
                let c = usize::from(cols[1] < cols[0]);
                out.push(Place { top: y + cols[c], column: Some(c), slot });
                cols[c] += slot.size.twelfths();
            }
        }
    }
    (out, y + cols[0].max(cols[1]))
}

/// A4 page geometry in millimetres; `render.rs` builds the Typst page from the same numbers.
pub mod geometry {
    pub const MARGIN_X: f64 = 13.0;
    pub const MARGIN_TOP: f64 = 13.0;
    pub const MARGIN_BOTTOM: f64 = 15.0;
    pub const WIDTH: f64 = 210.0 - 2.0 * MARGIN_X;
    /// Space between the two columns of half-width sections.
    pub const GUTTER: f64 = 5.0;
    /// The masthead on page 1 and the running head on the others take this much off the top.
    pub const MASTHEAD: f64 = 26.0;
    pub const RUNNING_HEAD: f64 = 10.0;
    /// Content height of a page below its head, kept a little short of the page so rounding
    /// can never push anything onto another sheet.
    pub fn body(page: usize) -> f64 {
        297.0 - MARGIN_TOP - MARGIN_BOTTOM - if page == 1 { MASTHEAD } else { RUNNING_HEAD } - 1.0
    }
    /// The section title and rules at the top of every slot, and the gap left under it.
    pub const SECTION_HEAD: f64 = 10.0;
    pub const SECTION_GAP: f64 = 3.0;
}

/// The room a widget has for its content: the slot minus the section head and gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    pub width_mm: f64,
    pub height_mm: f64,
    pub slot: Slot,
}

/// One line of body text (9.5pt with leading), for estimates.
pub const LINE_MM: f64 = 4.3;

impl Room {
    /// The room of `slot` on 1-based `page`.
    pub fn new(slot: Slot, page: usize) -> Self {
        use geometry::*;
        let width_mm = match slot.width {
            Width::Full => WIDTH,
            Width::Half => (WIDTH - GUTTER) / 2.0,
        };
        let h = body(page) * f64::from(slot.size.twelfths()) / f64::from(PAGE);
        Room { width_mm, height_mm: (h - SECTION_HEAD - SECTION_GAP).max(0.0), slot }
    }

    /// Text columns for a widget that uses `wide` columns across the full page: half-width slots
    /// get one.
    pub fn columns(&self, wide: usize) -> usize {
        match self.slot.width {
            Width::Full => wide,
            Width::Half => 1,
        }
    }

    /// Lines of body text that fit in one column.
    pub fn lines(&self) -> usize {
        (self.height_mm / LINE_MM) as usize
    }

    /// About how many items of `lines_each` lines fit in `cols` columns, plus one spare so the
    /// renderer, which measures exactly, has the last word. At least 1.
    pub fn items(&self, lines_each: usize, cols: usize) -> usize {
        (self.lines() / lines_each.max(1)) * cols + 1
    }

    /// Words of prose that fill the room in `cols` columns, for LLM length targets.
    pub fn words(&self, cols: usize) -> usize {
        let per_line = self.width_mm / cols as f64 / 2.6 / 5.5; // ~2.6mm per char, ~5.5 chars per word
        (self.lines() as f64 * per_line * cols as f64 * 0.85) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Size::*;
    use Width::Half as H;

    fn used(slots: &[Slot]) -> u32 {
        plan(slots).1
    }

    #[test]
    fn full_width_sections_stack() {
        let s = |size| Slot::new(size, Width::Full);
        assert_eq!(used(&[s(Quarter), s(Third), s(Third)]), 11);
        assert_eq!(used(&[s(Half), s(Half)]), 12);
        assert!(used(&[s(Half), s(Half), s(Quarter)]) > PAGE);
        assert_eq!(used(&[]), 0);
    }

    #[test]
    fn half_width_sections_share_a_band() {
        let h = |size| Slot::new(size, H);
        // Left: half + quarter, right: half → band of 9, then a full-width quarter.
        let slots = [h(Half), h(Half), h(Quarter), Slot::new(Quarter, Width::Full)];
        let (places, total) = plan(&slots);
        assert_eq!(total, 12);
        let p: Vec<(u32, Option<usize>)> = places.iter().map(|p| (p.top, p.column)).collect();
        assert_eq!(p, [(0, Some(0)), (0, Some(1)), (6, Some(0)), (9, None)]);
        assert!(used_over(&[h(Full), h(Full), h(Quarter)]));
        assert_eq!(used(&[h(Full), h(Full)]), 12);
    }

    fn used_over(slots: &[Slot]) -> bool {
        used(slots) > PAGE
    }

    #[test]
    fn room_shrinks_under_the_masthead_and_in_columns() {
        let p1 = Room::new(Slot::new(Half, Width::Full), 1);
        let p2 = Room::new(Slot::new(Half, Width::Full), 2);
        assert!(p1.height_mm < p2.height_mm);
        let half = Room::new(Slot::new(Half, H), 2);
        assert!(half.width_mm < p2.width_mm / 2.0);
        assert_eq!(half.columns(3), 1);
        assert!(Room::new(Slot::PAGE, 2).items(3, 3) > p2.items(3, 3));
    }
}
