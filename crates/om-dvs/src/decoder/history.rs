//! Fixed-size stereo history that always exposes its newest samples as contiguous slices.

pub(crate) struct History {
    // Each sample is stored twice, `capacity` apart, so any recent span is one slice.
    left: Vec<f32>,
    right: Vec<f32>,
    capacity: usize,
    next: usize,
    filled: usize,
}

impl History {
    pub fn new(capacity: usize) -> Self {
        Self {
            left: vec![0.0; capacity * 2],
            right: vec![0.0; capacity * 2],
            capacity,
            next: 0,
            filled: 0,
        }
    }

    pub fn push(&mut self, left: f32, right: f32) {
        let (i, j) = (self.next, self.next + self.capacity);
        (self.left[i], self.left[j]) = (left, left);
        (self.right[i], self.right[j]) = (right, right);
        self.next = (self.next + 1) % self.capacity;
        self.filled = (self.filled + 1).min(self.capacity);
    }

    /// The newest `len` frames, or `None` until that many have arrived.
    pub fn last(&self, len: usize) -> Option<(&[f32], &[f32])> {
        if len > self.filled {
            return None;
        }
        let end = self.next + self.capacity;
        Some((&self.left[end - len..end], &self.right[end - len..end]))
    }
}
