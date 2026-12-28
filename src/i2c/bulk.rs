//! Moving the bytes of a transfer without the CPU

use super::Error;
use crate::pac::i2c::I2c as Regs;

/// Moves the bytes of an operation from or to the I2C, instead of the CPU
pub(super) trait Bulk {
    /// Start to write as many of the bytes as possible, and return their number
    fn write(&mut self, regs: Regs, bytes: &[u8]) -> usize;

    /// Start to read as many of the bytes as possible, and return their number
    ///
    /// The caller switches the automatic acknowledges on. They are switched off again after these bytes.
    fn read(&mut self, regs: Regs, bytes: &mut [u8]) -> usize;

    /// Whether some of these bytes haven't been moved yet
    fn is_busy(&mut self) -> Result<bool, Error>;

    /// Whether some bytes have been read since the last call
    fn has_received(&mut self) -> bool;

    /// Stop it
    fn stop(&mut self);

    /// Wake a task if there is an error
    #[cfg(feature = "_efemb")]
    fn register_waker(&self, waker: &core::task::Waker);
}

/// The CPU moves all the bytes
pub(super) struct NoBulk;

impl Bulk for NoBulk {
    fn write(&mut self, _: Regs, _: &[u8]) -> usize {
        0
    }

    fn read(&mut self, _: Regs, _: &mut [u8]) -> usize {
        0
    }

    fn is_busy(&mut self) -> Result<bool, Error> {
        Ok(false)
    }

    fn has_received(&mut self) -> bool {
        false
    }

    fn stop(&mut self) {}

    #[cfg(feature = "_efemb")]
    fn register_waker(&self, _: &core::task::Waker) {}
}
