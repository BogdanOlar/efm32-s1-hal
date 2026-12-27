//! Source and destination buffers of the transfer tests

use core::ops::{Deref, Range};
use defmt::{assert, assert_eq, Format};

/// `N` bytes to send: the values 1 to 254, over and over
///
/// 0 is the initial value of a [`Buf`], and 0xFF is what an SPI sends when it runs out of data. The DMA blocks differ
/// from each other, since their size isn't a multiple of 254.
#[repr(align(16))]
pub struct Pattern<const N: usize>([u8; N]);

impl<const N: usize> Pattern<N> {
    pub const fn new() -> Self {
        let mut bytes = [0; N];
        let mut i = 0;
        while i < N {
            bytes[i] = 1 + (i % 254) as u8;
            i += 1;
        }
        Self(bytes)
    }
}

impl<const N: usize> Default for Pattern<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Deref for Pattern<N> {
    type Target = [u8; N];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Size of the margins of a [`Buf`]
const MARGIN: usize = 16;

/// Destination of a transfer, between two margins which reveal the writes outside of it
#[repr(C, align(16))]
pub struct Buf<const N: usize> {
    before: [u8; MARGIN],
    data: [u8; N],
    after: [u8; MARGIN],
}

impl<const N: usize> Buf<N> {
    pub const fn new() -> Self {
        Self {
            before: [0; MARGIN],
            data: [0; N],
            after: [0; MARGIN],
        }
    }

    /// Fill the buffer with zeros, and borrow it
    pub fn clear(&mut self) -> &mut [u8; N] {
        self.data.fill(0);
        &mut self.data
    }

    /// Check that `range` has the `expected` bytes (from their index in the range), and that nothing else was written
    ///
    /// `case` is shown if the check fails.
    pub fn check(&self, case: impl Format, range: Range<usize>, expected: impl Fn(usize) -> u8) {
        assert_eq!(self.before, [0; MARGIN], "{}: before the buffer", case);
        assert_eq!(self.after, [0; MARGIN], "{}: after the buffer", case);
        assert!(range.end <= N);
        // Start with the last byte: it's the last one written, if the transfer isn't done
        for (i, byte) in self.data.iter().enumerate().rev() {
            let expected = if range.contains(&i) {
                expected(i - range.start)
            } else {
                0
            };
            assert_eq!(*byte, expected, "{}: byte {}", case, i);
        }
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}
