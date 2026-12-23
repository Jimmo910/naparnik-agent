//! Geometry for the legacy inline terminal viewport.

use ratatui::layout::{Rect, Size};

/// The most rows of the inline viewport for a terminal of `rows` rows: half of it, at least 6
/// and at most 20 rows, never more than the terminal has.
pub fn viewport_rows(rows: u16) -> u16 {
    (rows / 2).clamp(6, 20).min(rows.max(1))
}

/// Where the viewport goes when the terminal is resized (see [`reanchor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Anchor {
    /// The new viewport's top row.
    pub top: u16,
    /// The new viewport's height: the rows asked for, at most the new height.
    pub rows: u16,
    /// The screen is cleared from this row down: the old viewport goes, wherever the terminal
    /// moved it.
    pub clear_from: u16,
}

/// The new place of a viewport at `viewport` when the screen went from `old` to `new` and the
/// new viewport has `rows` rows, without asking the terminal where things went.
///
/// - Taller (or only wider/narrower): a viewport on the bottom rows stays on the bottom rows
///   (terminals bring rows back from the scrollback and keep the bottom row in place); one with
///   free rows below stays where it is (it fits: the viewport grows by at most half the rows the
///   screen gains).
/// - Lower: it stays where it is when it fits, else it moves up to the bottom rows. Terminals
///   drop rows from the top (always, when the cursor is near the bottom; some always) or empty
///   rows from the bottom, so the old viewport now starts somewhere between its old top and that
///   minus the rows lost: the screen is cleared from the lower bound, so nothing of it stays.
///
/// A terminal that rewraps lines on a width change may leave parts of the old viewport above
/// the new one; ratatui itself clears the whole screen then, which would wipe the visible
/// history.
pub(crate) fn reanchor(viewport: Rect, old: Size, new: Size, rows: u16) -> Anchor {
    let rows = rows.clamp(1, new.height.max(1));
    let lowest = new.height.saturating_sub(rows);
    if new.height >= old.height {
        let top = if viewport.bottom() >= old.height {
            lowest
        } else {
            viewport.y.min(lowest)
        };
        Anchor {
            top,
            rows,
            clear_from: top,
        }
    } else {
        let top = viewport.y.min(lowest);
        let lost = old.height - new.height;
        Anchor {
            top,
            rows,
            clear_from: top.min(viewport.y.saturating_sub(lost)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_is_half_the_terminal_within_bounds() {
        assert_eq!(viewport_rows(50), 20);
        assert_eq!(viewport_rows(30), 15);
        assert_eq!(viewport_rows(10), 6);
        assert_eq!(viewport_rows(4), 4);
        assert_eq!(viewport_rows(0), 1);
    }

    #[test]
    fn a_resize_reanchors_the_viewport_without_leaving_the_old_one() {
        let at = |y, height| Rect::new(0, y, 100, height);
        let size = |height| Size::new(100, height);
        // On the bottom rows, the screen grows: stays on the bottom rows.
        assert_eq!(
            reanchor(at(16, 16), size(32), size(40), viewport_rows(40)),
            Anchor {
                top: 20,
                rows: 20,
                clear_from: 20
            }
        );
        // Free rows below, the screen grows: stays where it is.
        assert_eq!(
            reanchor(at(3, 16), size(32), size(40), viewport_rows(40)),
            Anchor {
                top: 3,
                rows: 20,
                clear_from: 3
            }
        );
        // Only the width changes: same place, same height.
        assert_eq!(
            reanchor(at(16, 16), size(32), size(32), viewport_rows(32)),
            Anchor {
                top: 16,
                rows: 16,
                clear_from: 16
            }
        );
        // On the bottom rows, the screen shrinks by 8: the terminal dropped 8 rows from the top,
        // the old viewport now starts at 8; the new one is on the bottom rows.
        assert_eq!(
            reanchor(at(16, 16), size(32), size(24), viewport_rows(24)),
            Anchor {
                top: 12,
                rows: 12,
                clear_from: 8
            }
        );
        // Free rows below, the screen shrinks: it stays if it fits, the old one may have moved up
        // by the lost rows.
        assert_eq!(
            reanchor(at(10, 16), size(32), size(24), viewport_rows(24)),
            Anchor {
                top: 10,
                rows: 12,
                clear_from: 2
            }
        );
        assert_eq!(
            reanchor(at(14, 16), size(32), size(24), viewport_rows(24)),
            Anchor {
                top: 12,
                rows: 12,
                clear_from: 6
            }
        );
        assert_eq!(
            reanchor(at(2, 6), size(10), size(4), viewport_rows(4)),
            Anchor {
                top: 0,
                rows: 4,
                clear_from: 0
            }
        );
    }

    #[test]
    fn a_resize_gives_the_viewport_the_rows_asked_for() {
        let at = |y, height| Rect::new(0, y, 100, height);
        let size = |height| Size::new(100, height);
        // An idle viewport of 3 rows under the history keeps its place and its height.
        assert_eq!(
            reanchor(at(10, 3), size(32), size(40), 3),
            Anchor {
                top: 10,
                rows: 3,
                clear_from: 10
            }
        );
        // On the bottom rows it stays there.
        assert_eq!(
            reanchor(at(29, 3), size(32), size(24), 3),
            Anchor {
                top: 21,
                rows: 3,
                clear_from: 21
            }
        );
        // Never more rows than the screen has.
        assert_eq!(reanchor(at(0, 3), size(32), size(2), 3).rows, 2);
    }
}
