//! Checks for all the SPI drivers
//!
//! They need the loopback mode of [`config`], in which an SPI receives what it sends.

use crate::buf::{Buf, Pattern};
use defmt::unwrap;
use efm32_s1_hal::{
    dma::descriptor::Descriptor,
    pac::usart::Usart,
    usart::spi::{Config, Divider, Error, MODE_2, TX_FILLER_BYTE},
};
use embedded_hal::spi::SpiBus;

/// Largest number of bytes moved by one DMA descriptor
pub const BLOCK: usize = Descriptor::MAX_TRANSFER_UNITS;

/// Lengths of the transfers
///
/// The DMA driver uses a different list of descriptors for one block, for two blocks, and for more.
pub const LENGTHS: [usize; 8] = [0, 1, 2, 3, BLOCK, BLOCK + 1, 2 * BLOCK, MAX_LENGTH];
pub const MAX_LENGTH: usize = 4 * BLOCK;

/// Bytes to send
pub static PATTERN: Pattern<MAX_LENGTH> = Pattern::new();

/// Configuration of the SPIs: a byte takes 32 core clock cycles
pub fn config() -> Config {
    Config::new(MODE_2, divider(1)).with_loopback(true)
}

/// Byte received in loopback mode, after sending the first `tx` bytes of [`PATTERN`]
fn received(tx: usize) -> impl Fn(usize) -> u8 {
    move |i| if i < tx { PATTERN[i] } else { TX_FILLER_BYTE }
}

/// `transfer` with all the combinations of TX and RX lengths, alternating between the SPIs
pub fn check_transfer<const K: usize>(mut spis: [&mut dyn SpiBus<Error = Error>; K]) {
    let mut buf = Buf::<MAX_LENGTH>::new();
    for tx in LENGTHS {
        for rx in LENGTHS {
            for spi in &mut spis {
                unwrap!(spi.transfer(&mut buf.clear()[..rx], &PATTERN[..tx]));
                buf.check(("tx, rx", tx, rx), 0..rx, received(tx));
            }
        }
    }
}

/// `write`, then `read`, which must not receive anything from the `write`. Once with a `flush` in between, and once
/// without, after two `write`s.
pub fn check_write_read(spi: &mut dyn SpiBus<Error = Error>) {
    let mut buf = Buf::<MAX_LENGTH>::new();
    for flush in [true, false] {
        for len in LENGTHS {
            unwrap!(spi.write(&PATTERN[..len]));
            if flush {
                unwrap!(spi.flush());
            } else {
                unwrap!(spi.write(&PATTERN[..len]));
            }
            unwrap!(spi.read(&mut buf.clear()[..len]));
            buf.check(("flush, length", flush, len), 0..len, received(0));
        }
    }
}

/// Invert the bits received by an SPI (`RXINV`, RM 16.5.1)
///
/// In loopback mode, the bytes received by an in-place transfer are the same as the ones sent. Inverting them reveals
/// the bytes which weren't written, or not yet.
pub fn invert_rx(regs: Usart) {
    regs.ctrl().modify(|w| w.set_rxinv(true));
}

/// Copy the first `len` bytes of [`PATTERN`] to the buffer, for an in-place transfer
pub fn fill(buf: &mut Buf<MAX_LENGTH>, len: usize) -> &mut [u8] {
    let words = &mut buf.clear()[..len];
    words.copy_from_slice(&PATTERN[..len]);
    words
}

/// `transfer_in_place` with all the lengths. Leaves the SPI with an inverted receiver input.
pub fn check_transfer_in_place(spi: &mut dyn SpiBus<Error = Error>, regs: Usart) {
    let mut buf = Buf::<MAX_LENGTH>::new();
    invert_rx(regs);
    for len in LENGTHS {
        unwrap!(spi.transfer_in_place(fill(&mut buf, len)));
        buf.check(("length", len), 0..len, |i| !PATTERN[i]);
    }
}

/// Async version of [`check_transfer`]. The buffer is borrowed, to keep it out of the future.
pub async fn check_transfer_async(
    spi: &mut impl embedded_hal_async::spi::SpiBus<Error = Error>,
    buf: &mut Buf<MAX_LENGTH>,
) {
    for tx in LENGTHS {
        for rx in LENGTHS {
            unwrap!(spi.transfer(&mut buf.clear()[..rx], &PATTERN[..tx]).await);
            buf.check(("tx, rx", tx, rx), 0..rx, received(tx));
        }
    }
}

/// Async version of [`check_write_read`], only with a `flush`
pub async fn check_write_read_async(
    spi: &mut impl embedded_hal_async::spi::SpiBus<Error = Error>,
    buf: &mut Buf<MAX_LENGTH>,
) {
    for len in LENGTHS {
        unwrap!(spi.write(&PATTERN[..len]).await);
        unwrap!(spi.flush().await);
        unwrap!(spi.read(&mut buf.clear()[..len]).await);
        buf.check(("length", len), 0..len, received(0));
    }
}

/// Async version of [`check_transfer_in_place`]
pub async fn check_transfer_in_place_async(
    spi: &mut impl embedded_hal_async::spi::SpiBus<Error = Error>,
    regs: Usart,
    buf: &mut Buf<MAX_LENGTH>,
) {
    invert_rx(regs);
    for len in LENGTHS {
        unwrap!(spi.transfer_in_place(fill(buf, len)).await);
        buf.check(("length", len), 0..len, |i| !PATTERN[i]);
    }
}

/// A divider which the SPI has
pub fn divider(divider: u32) -> Divider {
    unwrap!(Divider::new(divider))
}
