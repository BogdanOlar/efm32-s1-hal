//! Shared code of the UART tests
//!
//! They need no wires: the receiver listens to the TX pin of its own UART, or to the one of another UART, since the two share a
//! pin.

use crate::{
    buf::Pattern,
    chip::{Uart0, Uart1},
};
use cortex_m::asm;
use defmt::{assert, assert_eq, unwrap};
pub use efm32_s1_hal::usart::uart::Config;
use efm32_s1_hal::{
    cmu::Clocks,
    usart::uart::{Baud, DataBits, Error, Parity, UartRxBlocking, UartTxBlocking},
    Peripherals,
};
use embedded_io::{Read, ReadReady, Write};
use Sent::{Bad, Good};

/// Bytes to send
pub static PATTERN: Pattern<600> = Pattern::new();

/// All the peripherals, again and again. Two drivers can share a pin, and each test uses the other ones only once at a time
pub fn steal() -> Peripherals {
    // SAFETY: see above
    unsafe { Peripherals::steal() }
}

/// Fast, but slow enough for the interrupt handlers
pub const RATE: u32 = 115_200;

/// [`RATE`]
pub fn baud(clocks: &Clocks) -> Baud {
    unwrap!(Baud::new(clocks, RATE))
}

/// The receiver gets what the same driver sends
pub fn loopback() -> Config {
    Config::default().with_loopback(true)
}

/// The pull-up resistor keeps the line high until there is a transmitter
pub fn pulled_up() -> Config {
    Config::default().with_pull_up(true)
}

/// Wait for `bits` bits at the baud rate of [`baud`]
pub fn wait_bits(clocks: &Clocks, bits: u32) {
    asm::delay(clocks.hf_core_clk() / RATE * bits);
}

/// A transmitter whose pin is the RX pin of [`receiver`]. That one has to be created first, since it configures the pin too
pub fn transmitter(clocks: &Clocks, config: &Config) -> UartTxBlocking<'static, Uart0> {
    let p = steal();
    UartTxBlocking::new(peri!(p, UART0), peri!(p, UART0_TX), baud(clocks), config)
}

/// See [`transmitter`]
pub fn receiver(clocks: &Clocks, config: &Config) -> UartRxBlocking<'static, Uart1> {
    let p = steal();
    UartRxBlocking::new(peri!(p, UART1), peri!(p, UART1_RX), baud(clocks), config)
}

/// Check what the receiver gets next, byte by byte, and that nothing else follows
pub fn check_received(
    rx: &mut (impl Read<Error = Error> + ReadReady),
    expected: impl IntoIterator<Item = Result<u8, Error>>,
) {
    for (i, expected) in expected.into_iter().enumerate() {
        let mut byte = [0];
        let received = rx.read(&mut byte).map(|count| {
            assert_eq!(count, 1);
            byte[0]
        });
        assert_eq!(received, expected, "number {}", i);
    }
    assert!(!unwrap!(rx.read_ready()));
}

/// A byte for a receiver with [`checked`]
#[derive(Clone, Copy)]
pub enum Sent {
    Good(u8),
    /// Any byte which causes this error
    Bad(Error),
}

/// Format of a receiver which can get each kind of error from another transmitter
pub fn checked() -> Config {
    pulled_up()
        .with_data_bits(DataBits::Seven)
        .with_parity(Parity::Even)
}

/// Send bytes to a receiver with [`checked`], one after the other
pub fn send(tx: &mut UartTxBlocking<'_, Uart0>, bytes: &[Sent]) {
    for byte in bytes {
        // With 8 data bits, the receiver takes the highest one for the parity bit, and the parity bit for the stop bit
        let longer = checked().with_data_bits(DataBits::Eight);
        let (config, byte) = match *byte {
            Good(byte) => (checked(), byte),
            Bad(Error::Parity) => (checked().with_parity(Parity::Odd), 0x55),
            Bad(Error::Framing) => (longer, 0x03),
            Bad(Error::Break) => (longer, 0x00),
            Bad(Error::Overrun) => continue,
        };
        tx.set_config(&config);
        unwrap!(tx.write(&[byte]));
        unwrap!(tx.flush());
    }
}

/// What the receiver should get, for [`check_received`]
pub fn expect(bytes: &[Sent]) -> impl Iterator<Item = Result<u8, Error>> + '_ {
    bytes.iter().map(|byte| match *byte {
        Good(byte) => Ok(byte),
        Bad(error) => Err(error),
    })
}

/// The errors which [`send`] can cause
pub const ERRORS: [Sent; 3] = [Bad(Error::Parity), Bad(Error::Framing), Bad(Error::Break)];
