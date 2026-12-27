//! Point tracking by pattern matching: the classic tracker compositors use.
//!
//! A pattern is cut around the point on the reference frame (zero mean, unit
//! norm) and searched for in each new frame by normalized cross-correlation
//! (NCC) over a window around the predicted position. The best integer
//! offset is refined to sub-pixel with a parabola through its neighbours.
//! NCC ignores brightness and contrast changes; the peak score (0..1) is the
//! match confidence.
//!
//! Coordinates are image pixels with pixel `i` covering `[i, i + 1)`, so the
//! centre of the top-left pixel is `(0.5, 0.5)`.

use crate::Pixels;

/// A single-channel image (luma).
#[derive(Clone, Debug)]
pub struct Luma {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Luma {
    /// Rec.709 luma of display-encoded straight-alpha pixels; transparent
    /// areas count as black.
    pub fn from_pixels(p: &Pixels) -> Self {
        let data = p.data.chunks_exact(4).map(|c| (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) * c[3]).collect();
        Self { width: p.width as usize, height: p.height as usize, data }
    }

    fn at(&self, x: isize, y: isize) -> f32 {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.data[y * self.width + x]
    }

    /// Bilinear sample at a continuous position; edges extend.
    pub fn sample(&self, x: f64, y: f64) -> f32 {
        let (u, v) = (x - 0.5, y - 0.5);
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = ((u - x0) as f32, (v - y0) as f32);
        let (x0, y0) = (x0 as isize, y0 as isize);
        let top = self.at(x0, y0) * (1.0 - fx) + self.at(x0 + 1, y0) * fx;
        let bottom = self.at(x0, y0 + 1) * (1.0 - fx) + self.at(x0 + 1, y0 + 1) * fx;
        top * (1.0 - fy) + bottom * fy
    }

    fn contains(&self, p: [f64; 2]) -> bool {
        p[0] >= 0.0 && p[1] >= 0.0 && p[0] <= self.width as f64 && p[1] <= self.height as f64
    }
}

/// A pattern to match: zero mean and unit norm, sampled on a grid centred
/// on the tracked point.
#[derive(Clone, Debug)]
pub struct Pattern {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

/// Odd sizes, so the point sits on a grid sample.
fn odd(n: f64) -> usize {
    (n.round().max(3.0) as usize) | 1
}

/// Samples a `w x h` grid centred on `c`, at whole-pixel steps.
fn grid(img: &Luma, c: [f64; 2], w: usize, h: usize) -> Vec<f32> {
    let (hw, hh) = ((w / 2) as f64, (h / 2) as f64);
    let mut out = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            out.push(img.sample(c[0] - hw + i as f64, c[1] - hh + j as f64));
        }
    }
    out
}

impl Pattern {
    /// The pattern of `size` (pixels) around `c`, or None when the area is
    /// flat (nothing to lock onto) or the point is off the image.
    pub fn cut(img: &Luma, c: [f64; 2], size: [f64; 2]) -> Option<Self> {
        if !img.contains(c) {
            return None;
        }
        let (w, h) = (odd(size[0]), odd(size[1]));
        let mut data = grid(img, c, w, h);
        let mean = data.iter().sum::<f32>() / data.len() as f32;
        data.iter_mut().for_each(|v| *v -= mean);
        let norm = data.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm < 1e-3 {
            return None;
        }
        data.iter_mut().for_each(|v| *v /= norm);
        Some(Self { w, h, data })
    }
}

/// Where a pattern was found and how well it matched (NCC, 0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    pub pos: [f64; 2],
    pub score: f64,
}

/// Searches `img` for `pat` within `search` pixels (width, height) around
/// `guess`. None when the guess is off the image.
pub fn find(img: &Luma, pat: &Pattern, guess: [f64; 2], search: [f64; 2]) -> Option<Match> {
    if !img.contains(guess) {
        return None;
    }
    let rx = (odd(search[0]).saturating_sub(pat.w) / 2).max(1);
    let ry = (odd(search[1]).saturating_sub(pat.h) / 2).max(1);
    // The window covering every candidate, on the same whole-pixel grid.
    let (ww, wh) = (pat.w + 2 * rx, pat.h + 2 * ry);
    let win = grid(img, guess, ww, wh);
    let n = (pat.w * pat.h) as f32;
    let (cols, rows) = (2 * rx + 1, 2 * ry + 1);
    let mut scores = vec![-1.0f32; cols * rows];
    for oy in 0..rows {
        for ox in 0..cols {
            let (mut sum, mut sq, mut dot) = (0.0f32, 0.0f32, 0.0f32);
            for j in 0..pat.h {
                let row = &win[(oy + j) * ww + ox..][..pat.w];
                let prow = &pat.data[j * pat.w..][..pat.w];
                for (v, p) in row.iter().zip(prow) {
                    sum += v;
                    sq += v * v;
                    dot += v * p;
                }
            }
            // The pattern has zero mean, so dot is already the covariance.
            let var = sq - sum * sum / n;
            if var > 1e-6 {
                scores[oy * cols + ox] = dot / var.sqrt();
            }
        }
    }
    let (best, &score) = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    let (bx, by) = (best % cols, best / cols);
    // Sub-pixel: a parabola through the peak and its neighbours, per axis.
    let peak = |a: f32, b: f32, c: f32| {
        let d = a - 2.0 * b + c;
        if d < 0.0 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) as f64 } else { 0.0 }
    };
    let at = |x: usize, y: usize| scores[y * cols + x];
    let sx = if bx > 0 && bx + 1 < cols { peak(at(bx - 1, by), score, at(bx + 1, by)) } else { 0.0 };
    let sy = if by > 0 && by + 1 < rows { peak(at(bx, by - 1), score, at(bx, by + 1)) } else { 0.0 };
    let pos = [guess[0] + bx as f64 - rx as f64 + sx, guess[1] + by as f64 - ry as f64 + sy];
    Some(Match { pos, score: (score as f64).clamp(0.0, 1.0) })
}

/// Follows one point frame to frame against its reference pattern, with
/// constant-velocity prediction so fast motion stays inside the search area.
pub struct PointTracker {
    pattern: Pattern,
    search: [f64; 2],
    last: [f64; 2],
    velocity: [f64; 2],
}

impl PointTracker {
    /// Starts at `start` on the reference frame. None when there is nothing
    /// to track there (a flat area, or off the image).
    pub fn new(reference: &Luma, start: [f64; 2], pattern: [f64; 2], search: [f64; 2]) -> Option<Self> {
        Some(Self { pattern: Pattern::cut(reference, start, pattern)?, search, last: start, velocity: [0.0, 0.0] })
    }

    /// Finds the point in the next frame.
    pub fn step(&mut self, img: &Luma) -> Option<Match> {
        let guess = [self.last[0] + self.velocity[0], self.last[1] + self.velocity[1]];
        let m = find(img, &self.pattern, guess, self.search)?;
        self.velocity = [m.pos[0] - self.last[0], m.pos[1] - self.last[1]];
        self.last = m.pos;
        Some(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth texture evaluated exactly at any position, so shifted copies
    /// have a known ground truth.
    fn texture(x: f64, y: f64) -> f32 {
        let blobs = [(30.0, 40.0, 6.0), (52.0, 33.0, 4.0), (41.0, 60.0, 5.0), (70.0, 55.0, 7.0), (60.0, 75.0, 3.5)];
        let mut v = 0.2 + 0.05 * (x * 0.21).sin() * (y * 0.17).cos();
        for (bx, by, r) in blobs {
            v += 0.6 * (-((x - bx).powi(2) + (y - by).powi(2)) / (2.0 * r * r)).exp();
        }
        v as f32
    }

    fn image(shift: [f64; 2]) -> Luma {
        let (w, h) = (128, 112);
        let data = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
                texture(x - shift[0], y - shift[1])
            })
            .collect();
        Luma { width: w, height: h, data }
    }

    #[test]
    fn finds_sub_pixel_shifts() {
        let reference = image([0.0, 0.0]);
        let pat = Pattern::cut(&reference, [50.0, 48.0], [21.0, 21.0]).unwrap();
        for shift in [[0.0, 0.0], [3.3, -1.7], [-6.6, 4.25], [10.5, 0.4]] {
            let m = find(&image(shift), &pat, [50.0, 48.0], [61.0, 61.0]).unwrap();
            let err = ((m.pos[0] - 50.0 - shift[0]).powi(2) + (m.pos[1] - 48.0 - shift[1]).powi(2)).sqrt();
            assert!(err < 0.15, "shift {shift:?}: found {:?}, error {err:.3} px", m.pos);
            assert!(m.score > 0.98, "score {}", m.score);
        }
    }

    #[test]
    fn follows_motion_faster_than_the_search_radius() {
        // 8 px per frame with a 21 px pattern and 31 px search (5 px radius):
        // after the first step only the velocity prediction keeps it inside.
        let mut t = PointTracker::new(&image([0.0, 0.0]), [40.0, 45.0], [21.0, 21.0], [31.0, 31.0]).unwrap();
        for (f, dx) in [4.0, 12.0, 20.0, 28.0].into_iter().enumerate() {
            let shift = [dx, dx / 4.0];
            let m = t.step(&image(shift)).unwrap();
            let err = ((m.pos[0] - 40.0 - shift[0]).powi(2) + (m.pos[1] - 45.0 - shift[1]).powi(2)).sqrt();
            assert!(err < 0.2, "frame {}: error {err:.3}", f + 1);
        }
    }

    #[test]
    fn flat_areas_and_lost_points_report_low_confidence() {
        let flat = Luma { width: 64, height: 64, data: vec![0.5; 64 * 64] };
        assert!(Pattern::cut(&flat, [32.0, 32.0], [15.0, 15.0]).is_none(), "nothing to lock onto");
        assert!(Pattern::cut(&image([0.0, 0.0]), [-5.0, 10.0], [15.0, 15.0]).is_none(), "off the image");
        let pat = Pattern::cut(&image([0.0, 0.0]), [50.0, 48.0], [21.0, 21.0]).unwrap();
        let noise = Luma { width: 128, height: 112, data: (0..128 * 112).map(|i| ((i * 7919) % 101) as f32 / 101.0).collect() };
        assert!(find(&noise, &pat, [50.0, 48.0], [41.0, 41.0]).unwrap().score < 0.5, "a different image matches badly");
    }
}
