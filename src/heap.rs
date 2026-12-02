//! The searches' priority queue: a 4-ary min-heap of (cost, node) packed in
//! one u64, the cost's bits above the node's. A cost is never negative, and
//! a non-negative f32's bits order as the number does, so one integer
//! comparison orders by cost and breaks ties by node, the same way every
//! run. It replaced `std::collections::BinaryHeap` of (f32, u32) entries
//! compared through `partial_cmp`, whose pops were an eighth of a route
//! (2026-11-30); ties then fell however the heap's layout left them.

pub struct MinHeap {
    v: Vec<u64>,
}

#[inline]
fn pack(cost: f32, node: u32) -> u64 {
    // -0.0 and any tiny negative from rounding count as 0
    let c = if cost > 0.0 { cost } else { 0.0 };
    ((c.to_bits() as u64) << 32) | node as u64
}

impl MinHeap {
    pub fn new() -> MinHeap {
        MinHeap { v: Vec::with_capacity(1024) }
    }

    pub fn push(&mut self, cost: f32, node: u32) {
        let key = pack(cost, node);
        let mut i = self.v.len();
        self.v.push(key);
        while i > 0 {
            let parent = (i - 1) / 4;
            if self.v[parent] <= key {
                break;
            }
            self.v[i] = self.v[parent];
            i = parent;
        }
        self.v[i] = key;
    }

    pub fn pop(&mut self) -> Option<(f32, u32)> {
        let top = *self.v.first()?;
        let last = self.v.pop().expect("not empty");
        let n = self.v.len();
        if n > 0 {
            let mut i = 0;
            loop {
                let first = 4 * i + 1;
                if first >= n {
                    break;
                }
                let end = (first + 4).min(n);
                let mut best = first;
                for c in first + 1..end {
                    if self.v[c] < self.v[best] {
                        best = c;
                    }
                }
                if self.v[best] >= last {
                    break;
                }
                self.v[i] = self.v[best];
                i = best;
            }
            self.v[i] = last;
        }
        Some((f32::from_bits((top >> 32) as u32), top as u32))
    }
}

impl Default for MinHeap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod heap_tests {
    use super::MinHeap;

    #[test]
    fn pops_in_cost_order_ties_by_node() {
        let mut h = MinHeap::new();
        let items = [(3.5f32, 7u32), (0.0, 9), (1.25, 4), (1.25, 2), (10.0, 1), (0.5, 3), (1.25, 8), (2.0, 5), (0.5, 6), (7.0, 0)];
        for &(c, n) in &items {
            h.push(c, n);
        }
        let mut want = items.to_vec();
        want.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut got = Vec::new();
        while let Some(x) = h.pop() {
            got.push(x);
        }
        assert_eq!(got, want);
    }
}
