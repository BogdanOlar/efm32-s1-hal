//! Shared code of the LEUART tests
//!
//! They need no wires: the LEUART shares each of its pins with a USART, which sends to it or receives from it. On a board, the two have
//! different clocks, so this also checks the baud rate.

use crate::{
    chip::{LeUart, LeUartReceiver, LeUartSender},
    uart::{
        steal, Sent,
        Sent::{Bad, Good},
    },
};
use defmt::unwrap;
#[cfg(not(feature = "_board"))]
use efm32_s1_hal::cmu::HfClkLePrescaler;
pub use efm32_s1_hal::leuart::Config;
use efm32_s1_hal::{
    cmu::{ClockConfig, Clocks, Cmu, LfBClockSource},
    leuart::{Baud, Error, LeUartBlocking, LeUartRxBlocking, LeUartTxBlocking, Parity},
    usart::uart::{self, UartRxBlocking, UartTxBlocking},
};
use embedded_io::Write;

/// Clock of the LEUART which is accurate enough for another UART
///
/// If the board isn't known, it's the clock of the USARTs. With that one, the chip never sleeps in EM2.
#[cfg(feature = "_board")]
pub const CLOCK_SOURCE: LfBClockSource = LfBClockSource::LfXO(crate::board::LFXO);
#[cfg(not(feature = "_board"))]
pub const CLOCK_SOURCE: LfBClockSource = LfBClockSource::HfClkLe(HfClkLePrescaler::Div4);

/// The highest usual rate with 32768 Hz
pub const RATE: u32 = 9_600;

/// Same as [`crate::init`], with [`CLOCK_SOURCE`]
pub fn init() -> Clocks {
    crate::enable_cycle_counter();
    let p = efm32_s1_hal::init(efm32_s1_hal::Config {
        clocks: ClockConfig {
            lfb: Some(CLOCK_SOURCE),
            ..crate::clock_config()
        },
        deep_sleep: true,
        supply: crate::SUPPLY,
    });
    Cmu::new(p.Cmu).freeze()
}

/// [`RATE`]
pub fn baud(clocks: &Clocks) -> Baud {
    unwrap!(Baud::new(unwrap!(clocks.lfb_clk()), RATE))
}

/// The receiver gets what the same driver sends
pub fn loopback() -> Config {
    Config::default().with_loopback(true)
}

/// The pull-up resistor keeps the line high until there is a transmitter
pub fn pulled_up() -> Config {
    Config::default().with_pull_up(true)
}

/// Format of a receiver which can get each kind of error
pub fn checked() -> Config {
    pulled_up().with_parity(Parity::Even)
}

/// Wait for `bits` bits at the baud rate of [`baud`]
pub fn wait_bits(clocks: &Clocks, bits: u32) {
    cortex_m::asm::delay(clocks.hf_core_clk() / RATE * bits);
}

/// Both halves
pub fn blocking(clocks: &Clocks, config: &Config) -> LeUartBlocking<'static, LeUart> {
    let p = steal();
    LeUartBlocking::new(
        peri!(p, LEUART),
        peri!(p, LEUART_TX),
        peri!(p, LEUART_RX),
        baud(clocks),
        config,
    )
}

/// Only the transmitter. The [`receiver`] has to be created first, since both configure the pin
pub fn blocking_tx(clocks: &Clocks, config: &Config) -> LeUartTxBlocking<'static, LeUart> {
    let p = steal();
    LeUartTxBlocking::new(peri!(p, LEUART), peri!(p, LEUART_TX), baud(clocks), config)
}

/// Only the receiver. It has to be created before the [`sender`], since both configure the pin
pub fn blocking_rx(clocks: &Clocks, config: &Config) -> LeUartRxBlocking<'static, LeUart> {
    let p = steal();
    LeUartRxBlocking::new(peri!(p, LEUART), peri!(p, LEUART_RX), baud(clocks), config)
}

/// The format of a USART which is the other device
pub fn uart_config(parity: Parity) -> uart::Config {
    uart::Config::default()
        .with_pull_up(true)
        .with_parity(parity)
}

/// Baud rate of a USART which is the other device
pub fn uart_baud(clocks: &Clocks, rate: u32) -> uart::Baud {
    unwrap!(uart::Baud::new(clocks, rate))
}

/// A USART which sends to the LEUART
pub fn sender(clocks: &Clocks, parity: Parity) -> UartTxBlocking<'static, LeUartSender> {
    let p = steal();
    UartTxBlocking::new(
        peri!(p, LEUART_SENDER),
        peri!(p, LEUART_RX),
        uart_baud(clocks, RATE),
        &uart_config(parity),
    )
}

/// A USART which receives from the LEUART
pub fn receiver(clocks: &Clocks, parity: Parity) -> UartRxBlocking<'static, LeUartReceiver> {
    let p = steal();
    UartRxBlocking::new(
        peri!(p, LEUART_RECEIVER),
        peri!(p, LEUART_TX),
        uart_baud(clocks, RATE),
        &uart_config(parity),
    )
}

/// Send bytes to a receiver with [`checked`], one after the other
pub fn send(clocks: &Clocks, tx: &mut UartTxBlocking<'_, LeUartSender>, bytes: &[Sent]) {
    for byte in bytes {
        // At half of the rate, the receiver takes the start bit and the first 4 data bits for a whole byte with its parity bit, and
        // the next one for the stop bit
        let (byte, parity, rate) = match *byte {
            Good(byte) => (byte, Parity::Even, RATE),
            Bad(Error::Parity) => (0x55, Parity::Odd, RATE),
            Bad(Error::Framing) => (0x0F, Parity::Even, RATE / 2),
            Bad(Error::Break) => (0x00, Parity::Even, RATE / 2),
            Bad(Error::Overrun) => continue,
        };
        tx.set_config(&uart_config(parity));
        tx.set_baud(uart_baud(clocks, rate));
        unwrap!(tx.write(&[byte]));
        unwrap!(tx.flush());
    }
    // The receiver gets the last byte a few cycles of its clock later
    wait_bits(clocks, 2);
}
