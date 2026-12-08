/// Fixed-capacity byte ring keeping the newest `cap` bytes. Allocates once.
pub struct Ring {
    buf: Box<[u8]>,
    /// Next write position.
    head: usize,
    len: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Ring {
            buf: vec![0; cap.max(1)].into_boxed_slice(),
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, mut bytes: &[u8]) {
        let cap = self.buf.len();
        if bytes.len() >= cap {
            bytes = &bytes[bytes.len() - cap..];
        }
        let first = bytes.len().min(cap - self.head);
        self.buf[self.head..self.head + first].copy_from_slice(&bytes[..first]);
        self.buf[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.head = (self.head + bytes.len()) % cap;
        self.len = (self.len + bytes.len()).min(cap);
    }

    /// Appends the buffered bytes, oldest first.
    pub fn copy_to(&self, out: &mut Vec<u8>) {
        let start = (self.head + self.buf.len() - self.len) % self.buf.len();
        let first = self.len.min(self.buf.len() - start);
        out.extend_from_slice(&self.buf[start..start + first]);
        out.extend_from_slice(&self.buf[..self.len - first]);
    }
}

#[cfg(test)]
mod tests {
    use super::Ring;

    fn tail(r: &Ring) -> Vec<u8> {
        let mut v = Vec::new();
        r.copy_to(&mut v);
        v
    }

    #[test]
    fn ring_wraps_keeps_tail() {
        let mut r = Ring::new(8);
        r.push(b"abcdefghijkl");
        assert_eq!(tail(&r), b"efghijkl");
        let mut r = Ring::new(8);
        r.push(b"abc");
        assert_eq!(tail(&r), b"abc");
        r.push(b"defgh");
        assert_eq!(tail(&r), b"abcdefgh");
        r.push(b"XYZ");
        assert_eq!(tail(&r), b"defghXYZ");
        r.push(b"");
        assert_eq!(tail(&r), b"defghXYZ");
    }
}
