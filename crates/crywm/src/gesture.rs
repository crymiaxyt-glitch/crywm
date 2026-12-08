//! Touchpad swipes: N fingers sideways switches workspace.

/// how far (touchpad units, ~px) the fingers travel before a swipe counts
const THRESHOLD: f64 = 90.0;
/// movement before we decide whether the swipe is sideways or vertical
const DECIDE: f64 = 12.0;

#[derive(Debug, Default, Clone)]
pub struct Swipe {
    pub dx: f64,
    pub dy: f64,
    /// Some(true) = sideways (ours), Some(false) = vertical (ignored)
    pub sideways: Option<bool>,
}

impl Swipe {
    pub fn update(&mut self, dx: f64, dy: f64) {
        self.dx += dx;
        self.dy += dy;
        if self.sideways.is_none() && self.dx.hypot(self.dy) >= DECIDE {
            self.sideways = Some(self.dx.abs() > self.dy.abs());
        }
    }

    /// Workspace step when the fingers lift: -1, +1 or 0.
    pub fn finish(&self, cancelled: bool, invert: bool) -> i32 {
        if cancelled || self.sideways != Some(true) || self.dx.abs() < THRESHOLD {
            return 0;
        }
        // fingers move left = content moves left = next workspace
        let d = if self.dx < 0.0 { 1 } else { -1 };
        if invert { -d } else { d }
    }
}

/// Target workspace for a swipe; no wrapping past the first or last.
pub fn target(cur: usize, step: i32, count: usize) -> Option<usize> {
    let n = cur as i32 + step;
    (step != 0 && n >= 0 && n < count as i32).then_some(n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swipe(moves: &[(f64, f64)]) -> Swipe {
        let mut s = Swipe::default();
        for &(x, y) in moves {
            s.update(x, y);
        }
        s
    }

    #[test]
    fn sideways_swipes() {
        assert_eq!(swipe(&[(-30.0, 2.0); 4]).finish(false, false), 1);
        assert_eq!(swipe(&[(30.0, -1.0); 4]).finish(false, false), -1);
        assert_eq!(swipe(&[(30.0, -1.0); 4]).finish(false, true), 1);
        assert_eq!(swipe(&[(-30.0, 0.0); 2]).finish(false, false), 0, "too short");
        assert_eq!(swipe(&[(-30.0, 0.0); 4]).finish(true, false), 0, "cancelled");
        // starts vertical, then wanders sideways: stays vertical
        assert_eq!(swipe(&[(0.0, 20.0), (-200.0, 0.0)]).finish(false, false), 0);
    }

    #[test]
    fn no_wrap() {
        assert_eq!(target(0, -1, 9), None);
        assert_eq!(target(8, 1, 9), None);
        assert_eq!(target(3, 1, 9), Some(4));
        assert_eq!(target(3, 0, 9), None);
    }
}
