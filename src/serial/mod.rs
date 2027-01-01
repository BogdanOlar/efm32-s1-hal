//! What the drivers of the [UART](crate::usart::uart) and the [LEUART](crate::leuart) have in common
//!
//! The two peripherals work in the same way, with other registers. [`Port`] and [`PortRegisters`] describe the differences.

#[cfg(feature = "_efemb")]
mod dma;
#[cfg(feature = "_efemb")]
mod efemb;
#[cfg(feature = "_efemb")]
pub(crate) use dma::Descriptors;
#[cfg(feature = "_efemb")]
pub(crate) use efemb::{Rx, State, Tx, impl_async, on_rx_interrupt, on_tx_interrupt};

use crate::{Registers, dma::ChReqSel};
use embassy_hal_internal::Peri;
use embedded_io::ErrorKind;

/// A USART, UART or LEUART
pub(crate) trait Port: Registers<Block: PortRegisters> {
    /// DMA request for the next byte to send
    const TX_REQUEST: ChReqSel;
    /// DMA request to take a received byte
    const RX_REQUEST: ChReqSel;

    /// Called before each byte which is sent. Several calls in a row are fine, also of the other functions
    fn start_sending() {}
    /// Called when everything is sent
    fn stop_sending() {}
    /// Whether the port stops in EM2, and so its DMA channels keep the chip in EM1 while they run, as the port itself does
    #[cfg(feature = "_efemb")]
    #[inline]
    fn needs_em1() -> bool {
        true
    }
    /// Called before the DMA sends bytes, after [`Port::start_sending`]
    #[cfg(feature = "_efemb")]
    fn start_tx_dma() {}
    /// Called after the DMA has written its last byte, by the interrupt handler of the DMA, and then again by the task
    #[cfg(feature = "_efemb")]
    fn stop_tx_dma() {}
    /// Called by the interrupt handler for each [`PortRegisters::TX_READY`]. If it returns `false`, that event stays enabled, so it's
    /// called again.
    #[cfg(feature = "_efemb")]
    #[inline]
    fn finish_tx_dma() -> bool {
        true
    }

    /// Have the interrupt handler of the transmitter run
    #[cfg(feature = "_efemb")]
    fn pend_tx_interrupt();
    /// Have the interrupt handler of the receiver run
    #[cfg(feature = "_efemb")]
    fn pend_rx_interrupt();
    /// What the drivers share with the interrupt handlers
    #[cfg(feature = "_efemb")]
    fn state() -> &'static State;
    /// Memory for the DMA of the receiver
    #[cfg(feature = "_efemb")]
    fn descriptors() -> &'static Descriptors;
}

/// The functions which every [`Port`] implements in the same way. TX and RX can have the same interrupt
///
/// The `static`s only take up memory in programs which use them.
macro_rules! impl_port {
    ($tx_irq:ident, $rx_irq:ident) => {
        #[cfg(feature = "_efemb")]
        fn pend_tx_interrupt() {
            use $crate::interrupt::typelevel::{self, Interrupt as _};
            typelevel::$tx_irq::pend();
        }

        #[cfg(feature = "_efemb")]
        #[inline]
        fn pend_rx_interrupt() {
            use $crate::interrupt::typelevel::{self, Interrupt as _};
            typelevel::$rx_irq::pend();
        }

        #[cfg(feature = "_efemb")]
        #[inline]
        fn state() -> &'static $crate::serial::State {
            static STATE: $crate::serial::State = $crate::serial::State::new();
            &STATE
        }

        #[cfg(feature = "_efemb")]
        fn descriptors() -> &'static $crate::serial::Descriptors {
            static DESCRIPTORS: $crate::serial::Descriptors = $crate::serial::Descriptors::new();
            &DESCRIPTORS
        }
    };
}
pub(crate) use impl_port;

/// The registers of a [`Port`]
///
/// The constants are bits of `IEN`, which `IF` and `IFC` also have.
#[cfg_attr(not(feature = "_efemb"), allow(dead_code))]
pub(crate) trait PortRegisters: Copy {
    /// Number of bytes in each of the two buffers, without the shift registers
    const CAPACITY: usize;

    /// There is space for more bytes to send
    const TX_READY: u32;
    /// Everything was sent
    const TX_COMPLETE: u32;
    /// A byte has arrived
    const RX_READY: u32;
    /// The RX buffer is full. 0 if there is no such event
    const RX_FULL: u32;
    /// A byte got lost
    const RX_OVERRUN: u32;
    /// The next byte has an error
    const RX_ERRORS: u32;

    /// The interrupts which are enabled
    fn enabled(self) -> u32;
    /// Enable interrupts, atomically
    fn enable(self, events: u32);
    /// Disable interrupts, atomically
    fn disable(self, events: u32);
    fn flags(self) -> u32;
    fn clear_flags(self, flags: u32);

    /// Whether the TX buffer is empty
    fn is_tx_ready(self) -> bool;
    /// Whether everything was sent. Before the first byte, this can be `false`
    fn is_tx_complete(self) -> bool;
    /// Whether [`PortRegisters::is_tx_complete`] is right. Only `flush` calls this, since it can take some time
    fn is_tx_idle(self) -> bool {
        true
    }
    fn write(self, byte: u8);

    /// Whether the RX buffer has a byte
    fn is_rx_ready(self) -> bool;
    fn is_rx_full(self) -> bool;
    /// Take the next byte from the RX buffer
    fn read(self) -> Frame;
    /// Whether the next byte in the RX buffer has an error
    fn has_error(self) -> bool;
    /// Drop everything in the RX buffer
    fn clear_rx(self);

    fn tx_address(self) -> usize;
    fn rx_address(self) -> usize;
}

/// A received byte
pub(crate) struct Frame {
    pub(crate) byte: u8,
    pub(crate) has_parity_error: bool,
    pub(crate) has_framing_error: bool,
}

/// Bit after the data bits which reveals some transmission errors
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Parity {
    /// No parity bit
    #[default]
    None,
    /// The number of ones is even, including the parity bit
    Even,
    /// The number of ones is odd, including the parity bit
    Odd,
}

/// The clock can't reach the baud rate, see `Baud::new`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BaudError;

impl core::fmt::Display for BaudError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the clock can't reach the baud rate")
    }
}

impl core::error::Error for BaudError {}

/// Errors of the receiver
///
/// The byte which had the error is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// At least one byte got lost, since the program, the interrupt handler or the DMA didn't take the earlier ones in time
    Overrun,
    /// The parity bit was wrong
    Parity,
    /// The stop bit was missing. The other device may have another baud rate or number of bits
    Framing,
    /// The line was low during a whole byte and its stop bit: the other device has sent a break, or is off
    Break,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Overrun => "receiver overrun",
            Self::Parity => "parity error",
            Self::Framing => "framing error",
            Self::Break => "break condition",
        })
    }
}

impl core::error::Error for Error {}

impl embedded_io::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Parity | Self::Framing => ErrorKind::InvalidData,
            Self::Overrun | Self::Break => ErrorKind::Other,
        }
    }
}

/// Division, rounded to the nearest number
pub(crate) fn div_round(dividend: u64, divisor: u64) -> u64 {
    (dividend + divisor / 2) / divisor
}

/// Send the first bytes, at least one, and return how many. The TX buffer must be empty.
fn send<T: Port>(peri: &Peri<'_, T>, bytes: &[u8]) -> usize {
    T::start_sending();
    let count = bytes.len().min(T::Block::CAPACITY);
    for &byte in &bytes[..count] {
        peri.regs().write(byte);
    }
    count
}

/// What the receiver has got next
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Byte(u8),
    Error(Error),
    /// The next one is an error, which can't be taken yet
    Blocked,
    Nothing,
}

/// Takes the bytes and the errors from the receiver, in the right order
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Reception {
    /// A byte got lost after the last one which was taken
    overrun: bool,
    /// A byte got lost after the next one
    overrun_after_next: bool,
}

impl Reception {
    const fn new() -> Self {
        Self {
            overrun: false,
            overrun_after_next: false,
        }
    }

    /// Take the next byte, or the next error if `take_error` is set
    fn next<R: PortRegisters>(&mut self, regs: R, take_error: bool) -> Next {
        if self.overrun {
            if !take_error {
                return Next::Blocked;
            }
            self.overrun = false;
            return Next::Error(Error::Overrun);
        }
        if !regs.is_rx_ready() {
            return Next::Nothing;
        }
        if !take_error && regs.has_error() {
            return Next::Blocked;
        }
        let frame = regs.read();

        // The receiver overwrites the byte in its shift register if the buffer is full (RM 16.3.2.8 and 17.3.5.1). So the lost byte
        // came after the last one which was in the buffer at that moment: the one which was just taken, or the next one if the
        // buffer has space for two.
        let has_overrun = regs.flags() & R::RX_OVERRUN != 0;
        if has_overrun {
            regs.clear_flags(R::RX_OVERRUN);
        }
        if R::CAPACITY > 1 {
            self.overrun = self.overrun_after_next;
            self.overrun_after_next = has_overrun;
        } else {
            self.overrun = has_overrun;
        }

        if frame.has_framing_error && frame.byte == 0 {
            Next::Error(Error::Break)
        } else if frame.has_framing_error {
            Next::Error(Error::Framing)
        } else if frame.has_parity_error {
            Next::Error(Error::Parity)
        } else {
            Next::Byte(frame.byte)
        }
    }

    /// Whether there is a byte or an error
    fn is_ready<R: PortRegisters>(&self, regs: R) -> bool {
        self.overrun || regs.is_rx_ready()
    }
}

/// What a blocking transmitter does after its setup
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) struct TxBlocking<'d, T: Port> {
    peri: Peri<'d, T>,
    /// There was a `write` after the last `flush`
    is_sending: bool,
}

impl<'d, T: Port> TxBlocking<'d, T> {
    pub(crate) fn new(peri: Peri<'d, T>) -> Self {
        Self {
            peri,
            is_sending: false,
        }
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        while !self.is_ready() {}
        self.is_sending = true;
        send(&self.peri, bytes)
    }

    pub(crate) fn flush(&mut self) {
        // The status is only set once something was sent
        if self.is_sending {
            let regs = self.peri.regs();
            while !(regs.is_tx_complete() && regs.is_tx_idle()) {}
            self.is_sending = false;
            T::stop_sending();
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.peri.regs().is_tx_ready()
    }
}

/// What a blocking receiver does after its setup
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) struct RxBlocking<'d, T: Port> {
    peri: Peri<'d, T>,
    reception: Reception,
}

impl<'d, T: Port> RxBlocking<'d, T> {
    pub(crate) fn new(peri: Peri<'d, T>) -> Self {
        Self {
            peri,
            reception: Reception::new(),
        }
    }

    pub(crate) fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let mut count = 0;
        while count < buf.len() {
            // An error waits until the bytes from before it are returned
            match self.reception.next(self.peri.regs(), count == 0) {
                Next::Byte(byte) => {
                    buf[count] = byte;
                    count += 1;
                }
                Next::Error(error) => return Err(error),
                Next::Blocked | Next::Nothing if count > 0 => break,
                Next::Blocked | Next::Nothing => {}
            }
        }
        Ok(count)
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.reception.is_ready(self.peri.regs())
    }
}

/// Implement the traits of `embedded-io` for the blocking drivers: a transmitter with the field `io: TxBlocking`, a receiver with
/// the field `io: RxBlocking`, and the driver which has both of them, as `tx` and `rx`
macro_rules! impl_blocking {
    ($instance:ident: $uart:ident, $tx:ident, $rx:ident) => {
        $crate::serial::impl_both_halves!($instance: $uart);

        impl<T: $instance> embedded_io::ErrorType for $tx<'_, T> {
            type Error = Error;
        }

        impl<T: $instance> embedded_io::Write for $tx<'_, T> {
            fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                Ok(self.io.write(buf))
            }

            fn flush(&mut self) -> Result<(), Self::Error> {
                self.io.flush();
                Ok(())
            }
        }

        impl<T: $instance> embedded_io::WriteReady for $tx<'_, T> {
            fn write_ready(&mut self) -> Result<bool, Self::Error> {
                Ok(self.io.is_ready())
            }
        }

        impl<T: $instance> embedded_io::ErrorType for $rx<'_, T> {
            type Error = Error;
        }

        impl<T: $instance> embedded_io::Read for $rx<'_, T> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                self.io.read(buf)
            }
        }

        impl<T: $instance> embedded_io::ReadReady for $rx<'_, T> {
            fn read_ready(&mut self) -> Result<bool, Self::Error> {
                Ok(self.io.is_ready())
            }
        }
    };
}
pub(crate) use impl_blocking;

/// Implement the traits of `embedded-io` for a driver which has a transmitter `tx` and a receiver `rx`
macro_rules! impl_both_halves {
    ($instance:ident: $uart:ident) => {
        impl<T: $instance> embedded_io::ErrorType for $uart<'_, T> {
            type Error = Error;
        }

        impl<T: $instance> embedded_io::Write for $uart<'_, T> {
            fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                embedded_io::Write::write(&mut self.tx, buf)
            }

            fn flush(&mut self) -> Result<(), Self::Error> {
                embedded_io::Write::flush(&mut self.tx)
            }
        }

        impl<T: $instance> embedded_io::WriteReady for $uart<'_, T> {
            fn write_ready(&mut self) -> Result<bool, Self::Error> {
                embedded_io::WriteReady::write_ready(&mut self.tx)
            }
        }

        impl<T: $instance> embedded_io::Read for $uart<'_, T> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                embedded_io::Read::read(&mut self.rx, buf)
            }
        }

        impl<T: $instance> embedded_io::ReadReady for $uart<'_, T> {
            fn read_ready(&mut self) -> Result<bool, Self::Error> {
                embedded_io::ReadReady::read_ready(&mut self.rx)
            }
        }
    };
}
pub(crate) use impl_both_halves;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    /// What a receiver holds: `CAPACITY` frames in its buffer, and one more in its shift register
    #[derive(Default)]
    struct Receiver {
        frames: VecDeque<(u8, bool)>,
        has_overrun: bool,
    }

    /// The registers of a receiver with a buffer for `CAPACITY` bytes, as far as [`Reception`] needs them
    #[derive(Clone, Copy)]
    struct Fake<'a, const CAPACITY: usize>(&'a RefCell<Receiver>);

    impl<const CAPACITY: usize> Fake<'_, CAPACITY> {
        /// A frame arrives. If there is no space, it replaces the one in the shift register (RM 16.3.2.8 and 17.3.5.1)
        fn receive(self, byte: u8, has_framing_error: bool) {
            let mut receiver = self.0.borrow_mut();
            if receiver.frames.len() > CAPACITY {
                receiver.frames.pop_back();
                receiver.has_overrun = true;
            }
            receiver.frames.push_back((byte, has_framing_error));
        }

        fn receive_all(self, bytes: impl IntoIterator<Item = u8>) {
            bytes.into_iter().for_each(|byte| self.receive(byte, false));
        }
    }

    impl<const CAPACITY: usize> PortRegisters for Fake<'_, CAPACITY> {
        const CAPACITY: usize = CAPACITY;
        const TX_READY: u32 = 1 << 0;
        const TX_COMPLETE: u32 = 1 << 1;
        const RX_READY: u32 = 1 << 2;
        const RX_FULL: u32 = 1 << 3;
        const RX_OVERRUN: u32 = 1 << 4;
        const RX_ERRORS: u32 = 1 << 5;

        fn flags(self) -> u32 {
            match self.0.borrow().has_overrun {
                true => Self::RX_OVERRUN,
                false => 0,
            }
        }

        fn clear_flags(self, flags: u32) {
            if flags & Self::RX_OVERRUN != 0 {
                self.0.borrow_mut().has_overrun = false;
            }
        }

        fn is_rx_ready(self) -> bool {
            !self.0.borrow().frames.is_empty()
        }

        fn read(self) -> Frame {
            let (byte, has_framing_error) = self.0.borrow_mut().frames.pop_front().unwrap();
            Frame {
                byte,
                has_parity_error: false,
                has_framing_error,
            }
        }

        fn has_error(self) -> bool {
            self.0.borrow().frames.front().is_some_and(|frame| frame.1)
        }

        fn enabled(self) -> u32 {
            unimplemented!()
        }

        fn enable(self, _events: u32) {
            unimplemented!()
        }

        fn disable(self, _events: u32) {
            unimplemented!()
        }

        fn is_tx_ready(self) -> bool {
            unimplemented!()
        }

        fn is_tx_complete(self) -> bool {
            unimplemented!()
        }

        fn write(self, _byte: u8) {
            unimplemented!()
        }

        fn is_rx_full(self) -> bool {
            unimplemented!()
        }

        fn clear_rx(self) {
            unimplemented!()
        }

        fn tx_address(self) -> usize {
            unimplemented!()
        }

        fn rx_address(self) -> usize {
            unimplemented!()
        }
    }

    /// Everything which the receiver has got, in the order in which a driver returns it
    fn take_all<R: PortRegisters>(reception: &mut Reception, regs: R) -> Vec<Next> {
        core::iter::from_fn(|| Some(reception.next(regs, true)))
            .take_while(|next| *next != Next::Nothing)
            .collect()
    }

    /// The error of a lost byte comes at the place of that byte, although the flag is raised while earlier bytes are
    /// still in the buffer
    #[test]
    fn overrun_of_a_usart() {
        let receiver = RefCell::default();
        let regs = Fake::<2>(&receiver);
        let mut reception = Reception::new();

        // 4 replaces 3
        regs.receive_all(1..=4);
        assert!(reception.is_ready(regs));
        assert_eq!(
            take_all(&mut reception, regs),
            [
                Next::Byte(1),
                Next::Byte(2),
                Next::Error(Error::Overrun),
                Next::Byte(4)
            ]
        );
        assert!(!reception.is_ready(regs));
        assert_eq!(reception, Reception::new());
    }

    /// Another byte gets lost before the driver has reached the place of the first one
    #[test]
    fn two_overruns_of_a_usart() {
        let receiver = RefCell::default();
        let regs = Fake::<2>(&receiver);
        let mut reception = Reception::new();

        regs.receive_all(1..=4);
        assert_eq!(reception.next(regs, true), Next::Byte(1));
        // 6 replaces 5
        regs.receive_all(5..=6);
        assert_eq!(
            take_all(&mut reception, regs),
            [
                Next::Byte(2),
                Next::Error(Error::Overrun),
                Next::Byte(4),
                Next::Error(Error::Overrun),
                Next::Byte(6)
            ]
        );
    }

    /// The buffer of the LEUART has one byte, so the lost one always came after the one which was just taken
    #[test]
    fn overrun_of_a_leuart() {
        let receiver = RefCell::default();
        let regs = Fake::<1>(&receiver);
        let mut reception = Reception::new();

        // 3 replaces 2
        regs.receive_all(1..=3);
        assert_eq!(reception.next(regs, true), Next::Byte(1));
        // The error is ready, although the receiver may have nothing
        assert!(reception.is_ready(regs));
        assert_eq!(
            take_all(&mut reception, regs),
            [Next::Error(Error::Overrun), Next::Byte(3)]
        );
    }

    /// Without space for an error, the bytes before it can still be taken
    #[test]
    fn errors_wait_for_space() {
        let receiver = RefCell::default();
        let regs = Fake::<2>(&receiver);
        let mut reception = Reception::new();

        regs.receive(1, false);
        regs.receive(2, true);
        assert_eq!(reception.next(regs, false), Next::Byte(1));
        assert_eq!(reception.next(regs, false), Next::Blocked);
        assert_eq!(reception.next(regs, true), Next::Error(Error::Framing));

        // A lost byte is such an error too
        regs.receive_all(3..=6);
        assert_eq!(reception.next(regs, false), Next::Byte(3));
        assert_eq!(reception.next(regs, false), Next::Byte(4));
        assert_eq!(reception.next(regs, false), Next::Blocked);
        assert_eq!(reception.next(regs, true), Next::Error(Error::Overrun));
        assert_eq!(reception.next(regs, false), Next::Byte(6));
        assert_eq!(reception.next(regs, false), Next::Nothing);
    }

    /// A break is a frame of zeros without a stop bit
    #[test]
    fn framing_errors() {
        let receiver = RefCell::default();
        let regs = Fake::<2>(&receiver);
        let mut reception = Reception::new();

        regs.receive(0, true);
        regs.receive(0x55, true);
        regs.receive(0, false);
        assert_eq!(
            take_all(&mut reception, regs),
            [
                Next::Error(Error::Break),
                Next::Error(Error::Framing),
                Next::Byte(0)
            ]
        );
    }

    #[test]
    fn rounded_division() {
        assert_eq!(div_round(10, 4), 3);
        assert_eq!(div_round(9, 4), 2);
        assert_eq!(div_round(0, 3), 0);
    }
}
