//! GPCRC - General Purpose Cyclic Redundancy Check
//!
//! ```rust,no_run
//! use efm32_s1_hal::crc::{algos, Crc};
//!
//! let mut p = efm32_s1_hal::init(Default::default());
//! let data = b"123456789";
//!
//! let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_16_ARC);
//! crc.update(data);
//! assert_eq!(crc.finalize(), 0xbb3d);
//!
//! // In several parts. `finalize` has started a new calculation
//! crc.update(&data[..4]);
//! crc.update(&data[4..]);
//! assert_eq!(crc.finalize(), 0xbb3d);
//!
//! // Another algorithm of the same width
//! crc.set_algorithm(&algos::CRC_16_MODBUS);
//!
//! // CRC-32 is another type, which needs a new driver
//! drop(crc);
//! let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_32_CKSUM);
//! crc.update(data);
//! assert_eq!(crc.finalize(), 0x765e7680);
//! ```

pub mod algos;

use crate::{Peri, Registers, cmu::PeripheralClock, peripherals};

crate::impl_registers!(Gpcrc: crate::pac::gpcrc::Gpcrc = GPCRC);

/// CRC driver, for the 16 bit algorithms (`Crc<u16>`), or the 32 bit ones (`Crc<u32>`)
///
/// Dropping it turns the GPCRC off.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Crc<'d, W: Word> {
    peri: Peri<'d, peripherals::Gpcrc>,
    xorout: W,
    refout: bool,
}

impl<'d, W: Word> Crc<'d, W> {
    /// Create the driver, ready for a calculation with `algorithm`
    pub fn new(peri: Peri<'d, peripherals::Gpcrc>, algorithm: &Algorithm<W>) -> Self {
        PeripheralClock::Gpcrc.enable();
        let mut crc = Self {
            peri,
            xorout: algorithm.xorout,
            refout: algorithm.refout,
        };
        crc.set_algorithm(algorithm);
        crc
    }

    /// Change the algorithm, and start a new calculation
    pub fn set_algorithm(&mut self, algorithm: &Algorithm<W>) {
        self.xorout = algorithm.xorout;
        self.refout = algorithm.refout;

        // The GPCRC takes both in reversed bit order. The polynomial of CRC-32 is fixed.
        let poly = W::poly(algorithm.poly);
        let p = self.peri.regs();
        p.poly().write(|w| w.set_poly(poly.unwrap_or(0)));
        p.init().write_value(W::init(algorithm.init));
        p.ctrl().modify(|w| {
            w.set_bitreverse(!algorithm.refin);
            w.set_polysel(poly.is_some());
            // Each result which is read starts a new calculation
            w.set_autoinit(true);
            w.set_en(true)
        });
        p.cmd().write(|w| w.set_init(true));
    }

    /// Push new data
    ///
    /// For words of more than one byte, the result depends on their byte order: convert them with `to_be_bytes` or
    /// `to_le_bytes`, as the other side expects them.
    pub fn update(&mut self, data: &[u8]) {
        let p = self.peri.regs();
        for b in data {
            p.inputdatabyte().write(|w| w.set_inputdatabyte(*b));
        }
    }

    /// Return the CRC of the data since the last call, and start a new calculation with the same [`Algorithm`]
    pub fn finalize(&mut self) -> W {
        let p = self.peri.regs();
        let result = match self.refout {
            true => p.data().read(),
            false => p.datarev().read(),
        };
        W::result(result, self.xorout)
    }
}

impl<W: Word> Drop for Crc<'_, W> {
    fn drop(&mut self) {
        self.peri.regs().ctrl().modify(|w| w.set_en(false));
        PeripheralClock::Gpcrc.disable();
    }
}

/// Width of a CRC: `u16` or `u32`
#[allow(private_bounds)]
pub trait Word: SealedWord {}

impl Word for u16 {}
impl Word for u32 {}

trait SealedWord: Copy {
    /// Polynomial for `GPCRC_POLY`, or `None` for the fixed one of CRC-32
    fn poly(poly: Self) -> Option<u16>;
    /// Initial value for `GPCRC_INIT`
    fn init(init: Self) -> u32;
    /// CRC from the data register
    fn result(data: u32, xorout: Self) -> Self;
}

impl SealedWord for u16 {
    fn poly(poly: Self) -> Option<u16> {
        Some(poly.reverse_bits())
    }

    fn init(init: Self) -> u32 {
        u32::from(init.reverse_bits())
    }

    fn result(data: u32, xorout: Self) -> Self {
        // CRC-16 only uses the lower half
        data as u16 ^ xorout
    }
}

impl SealedWord for u32 {
    fn poly(_poly: Self) -> Option<u16> {
        None
    }

    fn init(init: Self) -> u32 {
        init.reverse_bits()
    }

    fn result(data: u32, xorout: Self) -> Self {
        data ^ xorout
    }
}

/// CRC algorithm
///
/// Can be either 16-bit CRC with any polynomial, or a 32-bit CRC with the fixed `0x04C11DB7` polynomial
///
/// [See the crc-catalogue](https://reveng.sourceforge.io/crc-catalogue/all.htm#crc.legend)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Algorithm<W> {
    poly: W,
    init: W,
    xorout: W,
    refin: bool,
    refout: bool,
}

impl Algorithm<u16> {
    /// Create a CRC-16 algo
    pub const fn new(poly: u16, init: u16, xorout: u16, refin: bool, refout: bool) -> Self {
        Self {
            poly,
            init,
            xorout,
            refin,
            refout,
        }
    }
}

impl Algorithm<u32> {
    /// Create the 32-bit `IEEE 802.3` CRC algo (`0x04C11DB7` polynomial)
    pub const fn new(init: u32, xorout: u32, refin: bool, refout: bool) -> Self {
        Self {
            poly: 0x04C11DB7,
            init,
            xorout,
            refin,
            refout,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The GPCRC shifts the other way round than the catalogue writes its values
    #[test]
    fn register_values() {
        assert_eq!(<u16 as SealedWord>::poly(0x8005), Some(0xA001));
        assert_eq!(<u16 as SealedWord>::init(0xFFFF), 0x0000_FFFF);
        assert_eq!(<u16 as SealedWord>::init(0x0001), 0x0000_8000);
        // Only the lower half of the data register counts
        assert_eq!(<u16 as SealedWord>::result(0x1234_BB3D, 0xFFFF), 0x44C2);

        assert_eq!(<u32 as SealedWord>::poly(0x04C1_1DB7), None);
        assert_eq!(<u32 as SealedWord>::init(0x0000_0001), 0x8000_0000);
        assert_eq!(
            <u32 as SealedWord>::result(0x1234_5678, 0xFFFF_FFFF),
            0xEDCB_A987
        );
    }
}
