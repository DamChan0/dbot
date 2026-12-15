/// Byte ring keeping the newest `cap` bytes. Grows on demand up to `cap`, so idle or
/// quiet workers cost nothing.
pub struct Ring {
    buf: Vec<u8>,
    cap: usize,
    /// Next write position once `buf` is full.
    head: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Ring {
            buf: Vec::new(),
            cap: cap.max(1),
            head: 0,
        }
    }

    pub fn push(&mut self, mut bytes: &[u8]) {
        let cap = self.cap;
        if bytes.len() >= cap {
            bytes = &bytes[bytes.len() - cap..];
        }
        // Still filling: plain append up to `cap`.
        let room = cap - self.buf.len();
        if room > 0 {
            let n = room.min(bytes.len());
            self.buf.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.buf.len() < cap || bytes.is_empty() {
                return;
            }
            self.head = 0;
        }
        let first = bytes.len().min(cap - self.head);
        self.buf[self.head..self.head + first].copy_from_slice(&bytes[..first]);
        self.buf[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.head = (self.head + bytes.len()) % cap;
    }

    /// Appends the buffered bytes, oldest first.
    pub fn copy_to(&self, out: &mut Vec<u8>) {
        // Not full: head is 0 and the data is already in order. Full: oldest at `head`.
        let (a, b) = self.buf.split_at(self.head);
        out.extend_from_slice(b);
        out.extend_from_slice(a);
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

    #[test]
    fn ring_allocates_lazily_and_fills_across_pushes() {
        let mut r = Ring::new(1 << 20);
        assert_eq!(r.buf.capacity(), 0);
        r.push(b"abc");
        assert!(r.buf.capacity() < 1 << 10);
        let mut r = Ring::new(8);
        r.push(b"abcde");
        r.push(b"fghij"); // crosses the fill boundary and wraps
        assert_eq!(tail(&r), b"cdefghij");
        r.push(b"k");
        assert_eq!(tail(&r), b"defghijk");
    }
}
