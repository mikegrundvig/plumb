//! Plane geometry the rasters need: distance from a point to a shape.

pub type P = [f64; 2];

#[derive(Clone)]
pub enum Shape {
    /// A closed polygon (a pad's copper, a keep-out).
    Poly(Vec<P>),
    /// A track: a segment with a half width and round ends.
    Seg(P, P, f64),
    /// A via's copper or a drilled hole.
    Circle(P, f64),
}

pub fn seg_dist(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0) };
    ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
}

/// Even-odd test.
pub fn in_poly(p: P, poly: &[P]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn edge_dist(p: P, poly: &[P]) -> f64 {
    let mut d = f64::MAX;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        d = d.min(seg_dist(p, poly[j], poly[i]));
        j = i;
    }
    d
}

impl Shape {
    /// Distance from the point to the shape's copper; 0 inside it.
    pub fn dist(&self, p: P) -> f64 {
        match self {
            Shape::Poly(v) => {
                if in_poly(p, v) {
                    0.0
                } else {
                    edge_dist(p, v)
                }
            }
            Shape::Seg(a, b, hw) => (seg_dist(p, *a, *b) - hw).max(0.0),
            Shape::Circle(c, r) => (((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2)).sqrt() - r).max(0.0),
        }
    }

    /// [min x, min y, max x, max y]
    pub fn bbox(&self) -> [f64; 4] {
        match self {
            Shape::Poly(v) => {
                let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                for p in v {
                    b[0] = b[0].min(p[0]);
                    b[1] = b[1].min(p[1]);
                    b[2] = b[2].max(p[0]);
                    b[3] = b[3].max(p[1]);
                }
                b
            }
            Shape::Seg(a, b, hw) => [a[0].min(b[0]) - hw, a[1].min(b[1]) - hw, a[0].max(b[0]) + hw, a[1].max(b[1]) + hw],
            Shape::Circle(c, r) => [c[0] - r, c[1] - r, c[0] + r, c[1] + r],
        }
    }
}

/// The distance from a point to a polygon's outline, wherever the point is.
pub fn edge_distance(p: P, shape: &Shape) -> f64 {
    match shape {
        Shape::Poly(v) => edge_dist(p, v),
        other => other.dist(p),
    }
}

/// How far inside the board outline a point is: the distance to the nearest
/// outline edge, or a negative number outside. `rings` is the outer outline
/// followed by any cut-outs.
pub fn inside_distance(p: P, rings: &[Vec<P>]) -> f64 {
    let mut inside = false;
    let mut d = f64::MAX;
    for ring in rings {
        if in_poly(p, ring) {
            inside = !inside;
        }
        d = d.min(edge_dist(p, ring));
    }
    if inside {
        d
    } else {
        -d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: [P; 4] = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];

    #[test]
    fn distances_to_each_shape() {
        // (shape, point, expected distance)
        let rows: [(Shape, P, f64); 7] = [
            (Shape::Poly(SQUARE.to_vec()), [1.0, 1.0], 0.0),          // inside
            (Shape::Poly(SQUARE.to_vec()), [3.0, 1.0], 1.0),          // beside an edge
            (Shape::Poly(SQUARE.to_vec()), [5.0, 6.0], 5.0),          // off a corner (3-4-5)
            (Shape::Seg([0.0, 0.0], [4.0, 0.0], 0.5), [2.0, 0.25], 0.0), // within the width
            (Shape::Seg([0.0, 0.0], [4.0, 0.0], 0.5), [2.0, 2.0], 1.5),  // beside it
            (Shape::Seg([0.0, 0.0], [4.0, 0.0], 0.5), [7.0, 4.0], 4.5),  // past the round end
            (Shape::Circle([1.0, 1.0], 0.4), [1.0, 3.0], 1.6),
        ];
        for (shape, p, want) in rows {
            assert!((shape.dist(p) - want).abs() < 1e-9, "{:?}: got {}, want {}", p, shape.dist(p), want);
        }
    }

    #[test]
    fn inside_distance_handles_cutouts() {
        let rings = vec![vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], vec![[4.0, 4.0], [6.0, 4.0], [6.0, 6.0], [4.0, 6.0]]];
        // (point, expected: positive inside the board, negative in a cut-out or outside)
        let rows: [(P, f64); 4] = [([1.0, 5.0], 1.0), ([5.0, 5.0], -1.0), ([3.0, 5.0], 1.0), ([12.0, 5.0], -2.0)];
        for (p, want) in rows {
            assert!((inside_distance(p, &rings) - want).abs() < 1e-9, "{:?}: got {}", p, inside_distance(p, &rings));
        }
    }
}

/// Squared distance between two points.
pub fn dist2(a: P, b: P) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}
