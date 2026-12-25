//! Minimum, maximum, average and history of readings, in base units.

pub const HISTORY: usize = 300;

pub struct Stats {
    pub min: f32,
    pub max: f32,
    sum: f64,
    pub count: u32,
    ring: [f32; HISTORY],
    head: usize,
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

impl Stats {
    pub const fn new() -> Self {
        Stats { min: 0.0, max: 0.0, sum: 0.0, count: 0, ring: [0.0; HISTORY], head: 0 }
    }

    pub fn reset(&mut self) {
        self.sum = 0.0;
        self.count = 0;
        self.head = 0;
    }

    pub fn push(&mut self, v: f32) {
        if self.count == 0 {
            self.min = v;
            self.max = v;
        }
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        self.sum += v as f64;
        self.count = self.count.saturating_add(1);
        self.ring[self.head] = v;
        self.head = (self.head + 1) % HISTORY;
    }

    pub fn avg(&self) -> f32 {
        if self.count == 0 { 0.0 } else { (self.sum / self.count as f64) as f32 }
    }

    /// Stored readings, oldest first.
    pub fn history(&self) -> impl Iterator<Item = f32> + '_ {
        let n = (self.count as usize).min(HISTORY);
        let start = (self.head + HISTORY - n) % HISTORY;
        (0..n).map(move |i| self.ring[(start + i) % HISTORY])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_after_wrapping() {
        let mut s = Stats::new();
        for i in 0..HISTORY + 25 {
            s.push(i as f32);
        }
        let h: Vec<f32> = s.history().collect();
        assert_eq!((h.len(), h[0], h[HISTORY - 1]), (HISTORY, 25.0, (HISTORY + 24) as f32));
        assert_eq!((s.min, s.max), (0.0, (HISTORY + 24) as f32));
        assert_eq!(s.avg(), (HISTORY + 24) as f32 / 2.0);
    }
}
