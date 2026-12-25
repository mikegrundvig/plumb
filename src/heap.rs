//! The searches' priority queue: a 4-ary min-heap of (cost, node) packed in
//! one u64, the cost's bits above the node's. A cost is never negative, and
//! a non-negative f32's bits order as the number does, so one integer
//! comparison orders by cost and breaks ties by node, the same way every
//! run. It replaced `std::collections::BinaryHeap` of (f32, u32) entries
//! compared through `partial_cmp`, whose pops were an eighth of a route
//! (2026-11-30); ties then fell however the heap's layout left them.

/// Four siblings, held together so that they lie in one line of the processor's cache.
#[derive(Clone, Copy)]
#[repr(align(32))]
struct Four([u64; 4]);

/// No key: greater than any (a cost's bits never reach it).
const NONE: u64 = u64::MAX;

/// Position 0 is `top`; position p >= 1 is `groups[(p - 1) / 4]`, slot `(p - 1) % 4`; the
/// children of position p are the four of `groups[p]`. Slots past the last key hold `NONE`.
///
/// The keys were one array, a node's four children wherever they fell in it: half the groups
/// lay across two cache lines, and taking the least off the heap, which reads a group at every
/// level, was a fifth of a route's time on a board whose searches hold millions of keys
/// (2026-12-05). The order keys come off in is the keys' own, so it is as it was.
pub struct MinHeap {
    top: u64,
    groups: Vec<Four>,
    /// Keys held, the top among them.
    len: usize,
}

#[inline]
fn pack(cost: f32, node: u32) -> u64 {
    // -0.0 and any tiny negative from rounding count as 0
    let c = if cost > 0.0 { cost } else { 0.0 };
    ((c.to_bits() as u64) << 32) | node as u64
}

impl MinHeap {
    pub fn new() -> MinHeap {
        MinHeap { top: NONE, groups: Vec::with_capacity(256), len: 0 }
    }

    #[inline]
    fn get(&self, p: usize) -> u64 {
        if p == 0 {
            self.top
        } else {
            self.groups[(p - 1) >> 2].0[(p - 1) & 3]
        }
    }

    #[inline]
    fn set(&mut self, p: usize, key: u64) {
        if p == 0 {
            self.top = key;
        } else {
            self.groups[(p - 1) >> 2].0[(p - 1) & 3] = key;
        }
    }

    pub fn push(&mut self, cost: f32, node: u32) {
        let key = pack(cost, node);
        let mut i = self.len;
        self.len += 1;
        if i > 0 && (i - 1) >> 2 == self.groups.len() {
            self.groups.push(Four([NONE; 4]));
        }
        while i > 0 {
            let parent = (i - 1) / 4;
            let above = self.get(parent);
            if above <= key {
                break;
            }
            self.set(i, above);
            i = parent;
        }
        self.set(i, key);
    }

    pub fn pop(&mut self) -> Option<(f32, u32)> {
        if self.len == 0 {
            return None;
        }
        let top = self.top;
        self.len -= 1;
        let last = self.get(self.len);
        self.set(self.len, NONE);
        if self.len > 0 {
            // the last key goes down from the top, the least child coming up at each level
            let mut i = 0;
            while i < self.groups.len() {
                let g = self.groups[i].0;
                let (a, b) = (if g[0] <= g[1] { 0 } else { 1 }, if g[2] <= g[3] { 2 } else { 3 });
                let best = if g[a] <= g[b] { a } else { b };
                if g[best] >= last {
                    break;
                }
                self.set(i, g[best]);
                i = 4 * i + 1 + best;
            }
            self.set(i, last);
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

    #[test]
    fn keys_pushed_and_popped_in_any_mix_come_off_in_order() {
        // thousands of keys, pushes and pops mixed (several levels of groups, groups part full),
        // against the library's heap of the same keys
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        let mut h = MinHeap::new();
        let mut reference: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::new();
        let mut x = 12345u64;
        let mut next = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as u32
        };
        for round in 0..20000 {
            let pushes = if round < 6000 { 2 } else { next() % 3 };
            for _ in 0..pushes {
                let (c, n) = ((next() % 5000) as f32 * 0.25, next() % 1000);
                h.push(c, n);
                reference.push(Reverse((c.to_bits(), n)));
            }
            if next() % 2 == 0 {
                assert_eq!(h.pop().map(|(c, n)| (c.to_bits(), n)), reference.pop().map(|r| r.0), "round {round}");
            }
        }
        while let Some(Reverse(want)) = reference.pop() {
            assert_eq!(h.pop().map(|(c, n)| (c.to_bits(), n)), Some(want));
        }
        assert_eq!(h.pop(), None);
    }
}
