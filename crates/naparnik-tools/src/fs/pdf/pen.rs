//! What stands between two strings of a page: it is told from the places where one ends and the
//! next begins.

/// Moves shorter than this part of the font size are only the fitting of letters.
const SPACE_GAP: f32 = 0.15;
/// From this gap on it is another column.
const COLUMN_GAP: f32 = 2.0;
/// A shift across the line of more than this is another line, of less an index or a power.
const LINE_SHIFT: f32 = 0.5;

/// Where a string ended, and its size, on the page.
struct End {
    x: f32,
    y: f32,
    size: f32,
}

impl End {
    fn of(place: [f32; 6], size: f32) -> Self {
        Self {
            x: place[4],
            y: place[5],
            size,
        }
    }

    /// What stands between this string and one that begins at `start`: nothing, a space, a tab
    /// (another column) or a line break. The distances are taken along the line of the text, so a
    /// turned page reads the same.
    fn gap(&self, start: [f32; 6], size: f32) -> Option<char> {
        let size = size.max(self.size);
        let length = start[0].hypot(start[1]);
        let (along_x, along_y) = (start[0] / length, start[1] / length);
        let (x, y) = (start[4] - self.x, start[5] - self.y);
        let along = x * along_x + y * along_y;
        let across = (y * along_x - x * along_y).abs();
        if across > LINE_SHIFT * size || along < -size {
            Some('\n')
        } else if along > COLUMN_GAP * size {
            Some('\t')
        } else if along > SPACE_GAP * size {
            Some(' ')
        } else {
            None
        }
    }
}

/// The end of the text of a page so far.
#[derive(Default)]
pub(super) struct Pen {
    /// Of the last string that was read or that a text replaced.
    text: Option<End>,
    /// Of the signs that say nothing, if they go on directly from there.
    skipped: Option<End>,
}

impl Pen {
    /// The gap before a string that begins at `start`. Signs that say nothing leave none when they
    /// fill it.
    pub(super) fn gap(&self, start: [f32; 6], size: f32) -> Option<char> {
        let gap = self.text.as_ref()?.gap(start, size)?;
        let skipped = self.skipped.as_ref();
        let filled = skipped.is_some_and(|skipped| skipped.gap(start, size).is_none());
        (!filled).then_some(gap)
    }

    /// The last string ended at `end`.
    pub(super) fn go(&mut self, end: [f32; 6], size: f32) {
        self.text = Some(End::of(end, size));
        self.skipped = None;
    }

    /// A string that says nothing stands from `start` to `end`: the place of the text stays.
    pub(super) fn skip(&mut self, start: [f32; 6], end: [f32; 6], size: f32) {
        if self.gap(start, size).is_none() {
            self.skipped = Some(End::of(end, size));
        }
    }
}
