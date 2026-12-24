//! Places and directions on a page.

use lopdf::{Document, Object};

use super::font::number;

/// A place and a direction: `[a b c d e f]` of the format.
#[derive(Debug, Clone, Copy)]
pub(super) struct Matrix(pub(super) [f32; 6]);

impl Matrix {
    pub(super) const SAME: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub(super) fn shift(x: f32, y: f32) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// `self` first, then `then`.
    pub(super) fn then(self, then: Self) -> Self {
        let ([a, b, c, d, e, f], m) = (self.0, then.0);
        Self([
            a * m[0] + b * m[2],
            a * m[1] + b * m[3],
            c * m[0] + d * m[2],
            c * m[1] + d * m[3],
            e * m[0] + f * m[2] + m[4],
            e * m[1] + f * m[3] + m[5],
        ])
    }

    /// Six numbers; anything else changes nothing.
    pub(super) fn of(doc: &Document, numbers: &[Object]) -> Self {
        let mut matrix = Self::SAME;
        if numbers.len() == matrix.0.len() {
            for (place, object) in matrix.0.iter_mut().zip(numbers) {
                *place = number(doc, object).unwrap_or(0.0);
            }
        }
        matrix
    }
}
