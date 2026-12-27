//! Serial Peripheral Interface Bus
//!
//! Specialize USART peripherals into SPI peripherals

pub mod dma;

use crate::pac::usart::vals::{Clkloc, Cshold, Cssetup, Databits, Parity, Rxloc, Stopbits, Txloc};
use crate::{
    dma::DmaError,
    gpio::{Drive, Flex, Pin, Pull},
    usart::{UsartId, UsartInstance},
};
use core::cmp::max;
use embassy_hal_internal::Peri;
use embedded_hal::spi::{Error, ErrorKind, ErrorType, Mode, Phase, Polarity, SpiBus};

/// SPI filler byte
///
/// Used when the SPI only needs to receive, in which case it will clock out this byte on MOSI
pub const TX_FILLER_BYTE: u8 = 0xFF;

/// Number of bytes which fit in the RX buffer and its shift register (RM 16.3.2.9). The TX side has the same size
/// (RM 16.3.2.6).
const FIFO_SIZE: u8 = 3;

/// Blocking Spi master
pub struct SpiBlocking<'d, T: UsartInstance> {
    low_level: SpiLowLevel<'d, T>,
    /// Number of bytes which were sent, but whose received byte wasn't read yet. At most [`FIFO_SIZE`], so that neither
    /// the TX nor the RX buffer overflows.
    in_flight: u8,
}

impl<'d, T: UsartInstance> SpiBlocking<'d, T> {
    /// New blocking SPI master
    pub fn new(parts: SpiParts<'d, T>, config: &Config) -> Self {
        Self {
            low_level: SpiLowLevel::new(parts, config),
            in_flight: 0,
        }
    }

    /// Set driver config
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Send one byte. The TX buffer must have space for it.
    fn send(&mut self, byte: u8) {
        self.low_level
            .peri
            .regs()
            .txdata()
            .write(|w| w.set_txdata(byte));
        self.in_flight += 1;
    }

    /// Send two bytes, without a pause in between. The TX buffer must have space for them.
    fn send_double(&mut self, b0: u8, b1: u8) {
        self.low_level.peri.regs().txdouble().write(|w| {
            w.set_txdata0(b0);
            w.set_txdata1(b1)
        });
        self.in_flight += 2;
    }

    /// Wait for the byte received during the oldest byte in flight
    ///
    /// The end of the transmission (`TXC`) doesn't mean that the byte is there: it can come later with
    /// [`Config::with_sms_delay`], which delays the last sample.
    fn receive(&mut self) -> Result<u8, SpiError> {
        let usart_p = self.low_level.peri.regs();
        wait_until(|| usart_p.status().read().rxdatav(), SpiError::RxUnderflow)?;
        self.in_flight -= 1;
        Ok(usart_p.rxdata().read().rxdata())
    }

    /// Same as two calls to [`Self::receive`], but faster. There must be at least two bytes in flight.
    #[inline(always)]
    fn receive_double(&mut self) -> Result<[u8; 2], SpiError> {
        let usart_p = self.low_level.peri.regs();
        wait_until(|| usart_p.status().read().rxfull(), SpiError::RxUnderflow)?;
        self.in_flight -= 2;
        // A read takes both bytes out of the buffer
        let received = usart_p.rxdouble().read();
        Ok([received.rxdata0(), received.rxdata1()])
    }

    /// Wait until there is space for two bytes, by discarding received bytes
    #[inline(always)]
    fn make_space(&mut self) -> Result<(), SpiError> {
        if self.in_flight == FIFO_SIZE {
            self.receive_double()?;
        } else if self.in_flight == FIFO_SIZE - 1 {
            self.receive()?;
        }
        Ok(())
    }

    /// Discard the bytes received during the bytes in flight, which come from a `write`
    fn discard_received(&mut self) -> Result<(), SpiError> {
        while self.in_flight > 0 {
            self.receive()?;
        }
        Ok(())
    }
}

/// Wait for a `condition` which depends on the SPI clock, or return `error` if it takes too long
fn wait_until(condition: impl Fn() -> bool, error: SpiError) -> Result<(), SpiError> {
    // TODO: maybe calculate a counter based on minimum possible baudrate.
    // The current value was determined empirically with a requested 1Hz baudrate in *Release* build (actually it's
    // ~316 Hz, with a Peripheral clock @ 19 Mhz).
    const MAX_COUNT: u32 = 1_000_000;
    let mut bail_countdown = MAX_COUNT;

    while !condition() {
        bail_countdown -= 1;

        if bail_countdown == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// SPI master
///
/// Which pins may serve as CLK/TX/RX is enforced at compile time by [`SpiParts::new`].
///
/// The SPI operating parameters are supplied via [`Config`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct SpiLowLevel<'d, T: UsartInstance> {
    peri: Peri<'d, T>,
    _pin_clk: Flex<'d>,
    _pin_tx: Flex<'d>,
    _pin_rx: Flex<'d>,
}

impl<'d, T: UsartInstance> SpiLowLevel<'d, T> {
    pub(crate) fn new(pins: SpiParts<'d, T>, config: &Config) -> Self {
        let mut instance = Self {
            peri: pins.peri,
            _pin_clk: pins.pin_clk,
            _pin_tx: pins.pin_tx,
            _pin_rx: pins.pin_rx,
        };
        let p = instance.peri.regs();

        // Enable clock
        crate::pac::CMU
            .hfperclken0()
            .modify(|w| w.set_usart(instance.peri.id() as usize, true));

        instance.reset();

        p.ctrl().write(|w| {
            // Set USART to Synchronous Mode
            w.set_sync(true);
            // Most significant bit first (the exact bit order is re-applied from `config` below)
            w.set_msbf(true);
            // Disable auto TX
            w.set_autotx(false)
        });

        p.frame().write(|w| {
            // 8 data bits
            w.set_databits(Databits::Eight);
            // 1 stop bit
            w.set_stopbits(Stopbits::One);
            // No parity
            w.set_parity(Parity::None)
        });

        // Master enable
        p.cmd().write(|w| w.set_masteren(true));

        p.ctrl().modify(|w| {
            // Auto CS: a `SpiBus` implementation must not control CS pin
            w.set_autocs(false);
            // No CS invert
            w.set_csinv(false)
        });

        p.timing().modify(|w| {
            w.set_cshold(Cshold::Zero);
            w.set_cssetup(Cssetup::Zero)
        });

        // Set IO pin routing for Usart
        p.routeloc0().modify(|w| {
            w.set_clkloc(Clkloc::from_bits(pins.clk_loc));
            w.set_txloc(Txloc::from_bits(pins.tx_loc));
            w.set_rxloc(Rxloc::from_bits(pins.rx_loc))
        });

        // Enable IO pins for Usart
        p.routepen().modify(|w| {
            w.set_clkpen(true);
            w.set_txpen(true);
            w.set_rxpen(true)
        });

        // Enable Usart
        p.cmd().write(|w| {
            w.set_rxen(true);
            w.set_txen(true)
        });

        // Apply the SPI operating configuration (mode, bit order, loopback, sample delay,
        // baudrate divider). This is the same path as `set_config`, so the initial state of the
        // driver matches a subsequent runtime reconfiguration.
        instance.set_config(config);

        instance
    }

    /// Set the SPI loopback flag
    ///
    /// Only the loopback bit of `CTRL` is touched; the rest of the register (synchronous mode,
    /// bit order, SPI mode, auto-TX, auto-CS, ...) is preserved.
    pub fn set_loopback(&mut self, enabled: bool) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match enabled {
            true => w.set_loopbk(true),
            false => w.set_loopbk(false),
        });
    }

    /// Set the SPI clock divider ratio `N`.
    ///
    /// The SPI clock becomes `fHFPERCLK / (2 * (N + 1))`. The driver programs `N` directly into
    /// the `USARTn_CLKDIV.DIV` field (the register value is `N << 5`, since the field starts at
    /// bit 3). `N = 0` selects the maximum baudrate (`fHFPERCLK / 2`).
    ///
    /// See [Reference Manual - 16.5.6](../../../../../doc/efm32pg1-rm.pdf#page=506).
    pub fn set_divider(&mut self, divider: u32) {
        let usart_p = self.peri.regs();

        // The `div` field starts at bit 3, so the register value is `divider << 5`
        // (equivalent to `256 * (fHFPERCLK/(2 * fbr) - 1)` per the reference manual, since the
        // field value is CLKDIV/8 and 256 = 2^8 -> shift by 8 - 3 = 5).
        let clk_div = divider << 5;

        usart_p.clkdiv().write(|w| w.set_div(clk_div));
    }

    /// Set the SPI mode
    ///
    /// You can use one of the predefined [`embedded-hal`](`embedded_hal::spi::Mode`) spi modes:
    ///   - [`MODE_0`](`embedded_hal::spi::MODE_0`): CPOL = 0, CPHA = 0
    ///   - [`MODE_1`](`embedded_hal::spi::MODE_1`): CPOL = 0, CPHA = 1
    ///   - [`MODE_2`](`embedded_hal::spi::MODE_2`): CPOL = 1, CPHA = 0
    ///   - [`MODE_3`](`embedded_hal::spi::MODE_3`): CPOL = 1, CPHA = 1
    pub fn set_mode(&mut self, mode: Mode) {
        let usart_p = self.peri.regs();

        usart_p.ctrl().modify(|w| {
            w.set_clkpol(mode.polarity == Polarity::IdleHigh);
            w.set_clkpha(mode.phase == Phase::CaptureOnSecondTransition)
        });
    }

    /// Set the SPI bit order via the `USARTn_CTRL.MSBF` field.
    ///
    /// See [Reference Manual - 16.5.1](../../../../../doc/efm32pg1-rm.pdf#page=494).
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match bit_order {
            BitOrder::LsbFirst => w.set_msbf(false),
            BitOrder::MsbFirst => w.set_msbf(true),
        });
    }

    /// Enable or disable the synchronous-master sample delay (`USARTn_CTRL.SMSDELAY`).
    ///
    /// When enabled, the master sample point is delayed to the next setup edge, which can improve
    /// timing margin and allow higher speeds with some slaves. See
    /// [Reference Manual - 16.5.1](../../../../../doc/efm32pg1-rm.pdf#page=494).
    pub fn set_sms_delay(&mut self, enabled: bool) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match enabled {
            true => w.set_smsdelay(true),
            false => w.set_smsdelay(false),
        });
    }

    /// Apply a [`Config`] to this driver at runtime.
    ///
    /// This reconfigures the SPI [`Mode`], [`BitOrder`], loopback flag, synchronous-master sample
    /// delay and baudrate divider in place, without rebuilding the driver. The USART peripheral
    /// and the pin routing remain fixed (they are bound at build time via [`SpiPins`]).
    pub fn set_config(&mut self, config: &Config) {
        self.set_mode(config.mode);
        self.set_bit_order(config.bit_order);
        self.set_loopback(config.loopback);
        self.set_sms_delay(config.sms_delay);
        self.set_divider(config.divider);
    }

    fn reset(&mut self) {
        let usart_p = self.peri.regs();

        // Use CMD first
        usart_p.cmd().write(|w| {
            w.set_rxdis(true);
            w.set_txdis(true);
            w.set_masterdis(true);
            w.set_rxblockdis(true);
            w.set_txtridis(true);
            w.set_cleartx(true);
            w.set_clearrx(true)
        });

        usart_p.ctrl().write_value(Default::default());
        usart_p.frame().write_value(Default::default());
        usart_p.trigctrl().write_value(Default::default());
        usart_p.clkdiv().write_value(Default::default());
        usart_p.ien().write_value(Default::default());

        // All flags for the IFC register fields
        const IFC_MASK: u32 = 0x0001FFF9;
        usart_p
            .ifc()
            .write_value(crate::pac::usart::regs::Ifs(IFC_MASK));

        usart_p.timing().write_value(Default::default());
        usart_p.routepen().write_value(Default::default());
        usart_p.routeloc0().write_value(Default::default());
        usart_p.routeloc1().write_value(Default::default());
        usart_p.input().write_value(Default::default());

        match self.peri.id() {
            // Only USART0 has IrDA
            UsartId::Usart0 => usart_p.irctrl().write_value(Default::default()),
            // Only USART1 has I2S
            UsartId::Usart1 => usart_p.i2sctrl().write_value(Default::default()),
        }
    }
}

/// The USART peripheral and CLK/TX/RX pins an [`dma::Spi`] driver is built from.
///
/// `SpiParts` is constructed via [`SpiParts::new`], which enforces at compile time that:
///   - the CLK pin is usable as the SPI clock output ([`UsartClkPin`]),
///   - the TX pin is usable as the SPI MOSI/TX output ([`UsartTxPin`]),
///   - the RX pin is usable as the SPI MISO/RX input ([`UsartRxPin`]).
///
/// The USART peripheral is selected by passing its singleton (`p.Usart0` or `p.Usart1`, from [`crate::init`]),
/// which is moved into the [`dma::Spi`] driver by [`dma::Spi::new`], so the same peripheral cannot be used to build a second
/// `Spi`. `SpiParts::new` erases the pins into [`Flex`] drivers (reading the routing locations first), so `SpiParts`
/// is not generic over the pins.
///
/// `SpiParts` only carries the peripheral and pin routing; the SPI operating mode, baudrate, bit
/// order, loopback and sample delay are all configured via the [`Config`] passed to [`dma::Spi::new`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SpiParts<'d, T: UsartInstance> {
    peri: Peri<'d, T>,
    pin_clk: Flex<'d>,
    pin_tx: Flex<'d>,
    pin_rx: Flex<'d>,
    clk_loc: u8,
    tx_loc: u8,
    rx_loc: u8,
}

impl<'d, T: UsartInstance> SpiParts<'d, T> {
    /// Collect the USART peripheral and its CLK/TX/RX pins for an [`dma::Spi`] driver.
    ///
    /// The USART peripheral is selected by passing its singleton (`p.Usart0` or `p.Usart1`). The trait bounds
    /// guarantee that only pins which can be routed as the SPI CLK/TX/RX of the USART are accepted. CLK and TX are
    /// configured as push-pull outputs, and RX as an input. SPI operating parameters (mode, baudrate, ...) are
    /// supplied separately via [`Config`] to [`dma::Spi::new`].
    ///
    /// Dropping the driver disconnects the pins. Pass `p.PC6.reborrow()` (etc.) instead of `p.PC6` to use the pins
    /// again after the driver is dropped.
    pub fn new(
        peri: Peri<'d, T>,
        pin_clk: Peri<'d, impl UsartClkPin>,
        pin_tx: Peri<'d, impl UsartTxPin>,
        pin_rx: Peri<'d, impl UsartRxPin>,
    ) -> Self {
        // Read the routing locations before erasing the pins, since the location traits are only implemented for the
        // pin singletons
        let clk_loc = pin_clk.loc();
        let tx_loc = pin_tx.loc();
        let rx_loc = pin_rx.loc();

        let mut pin_clk = Flex::new(pin_clk);
        pin_clk.set_as_output(Drive::Primary);
        let mut pin_tx = Flex::new(pin_tx);
        pin_tx.set_as_output(Drive::Primary);
        let mut pin_rx = Flex::new(pin_rx);
        pin_rx.set_as_input(Pull::None, false);

        Self {
            peri,
            pin_clk,
            pin_tx,
            pin_rx,
            clk_loc,
            tx_loc,
            rx_loc,
        }
    }
}

/// SPI bit order, selected via the `USARTn_CTRL.MSBF` field.
///
/// See [Reference Manual - 16.5.1](../../../../../doc/efm32pg1-rm.pdf#page=494).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BitOrder {
    /// Least-significant bit first (`MSBF = 0`).
    ///
    /// This is the USART's reset default and matches most SPI slaves' expectation.
    LsbFirst,
    /// Most-significant bit first (`MSBF = 1`).
    ///
    /// Useful for devices whose datasheet specifies MSB-first framing.
    #[default]
    MsbFirst,
}

/// SPI operating configuration for the [`SpiBlocking`] and [`dma::Spi`] drivers.
///
/// `Config` carries the settings that can be changed on an existing driver via
/// [`SpiBlocking::set_config`] / [`dma::Spi::set_config`]:
///   - the SPI [`Mode`] (CPOL/CPHA),
///   - the baudrate divider `N`,
///   - the [`BitOrder`],
///   - the loopback flag (debug/test; off by default),
///   - the synchronous-master sample delay (`SMSDELAY`; off by default).
///
/// The baudrate is specified as a *divider ratio* `N` rather than a target frequency: the SPI
/// clock becomes `fHFPERCLK / (2 * (N + 1))`, and `N` is programmed directly into the
/// `USARTn_CLKDIV.DIV` field. This matches the reference manual formula
/// `USARTn_CLKDIV = 256 * (fHFPERCLK/(2 * fbr) - 1)`, where `N = fHFPERCLK/(2 * fbr) - 1`. See
/// [Reference Manual - 16.5.6](../../../../../doc/efm32pg1-rm.pdf#page=506).
///
/// Every field has a sane default (see [`Config::default`]), so a `Config` is always valid by
/// construction: every `u32` is a valid divider (`0` selects the maximum baudrate), and the
/// remaining fields are enums/bools with no invalid representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    mode: Mode,
    divider: u32,
    bit_order: BitOrder,
    loopback: bool,
    sms_delay: bool,
}

impl Default for Config {
    /// A conservative default: [`MODE_0`], maximum baudrate (`N = 0`),
    /// [`BitOrder::MsbFirst`], loopback disabled, sample delay disabled.
    ///
    /// [`MODE_0`]: embedded_hal::spi::MODE_0
    fn default() -> Self {
        Self {
            mode: embedded_hal::spi::MODE_0,
            divider: 0,
            bit_order: BitOrder::MsbFirst,
            loopback: false,
            sms_delay: false,
        }
    }
}

impl Config {
    /// Create a new `Config` with the given [`Mode`] and baudrate divider `N`.
    ///
    /// The resulting SPI clock is `fHFPERCLK / (2 * (N + 1))`. `N = 0` selects the maximum
    /// baudrate. All other fields take their [`Config::default`] values (MSB-first, loopback
    /// off, sample delay off).
    pub fn new(mode: Mode, divider: u32) -> Self {
        Self {
            mode,
            divider,
            ..Self::default()
        }
    }

    /// Set the SPI [`Mode`] of this configuration.
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the baudrate divider `N` of this configuration.
    ///
    /// The resulting SPI clock is `fHFPERCLK / (2 * (N + 1))`.
    pub fn with_divider(mut self, divider: u32) -> Self {
        self.divider = divider;
        self
    }

    /// Set the [`BitOrder`] of this configuration.
    pub fn with_bit_order(mut self, bit_order: BitOrder) -> Self {
        self.bit_order = bit_order;
        self
    }

    /// Enable or disable loopback mode in this configuration.
    pub fn with_loopback(mut self, enabled: bool) -> Self {
        self.loopback = enabled;
        self
    }

    /// Enable or disable the synchronous-master sample delay (`SMSDELAY`).
    ///
    /// When set, the master sample point is delayed to the next setup edge, which can improve
    /// timing margin and allow communication at higher speeds with some slaves. See
    /// [Reference Manual - 16.5.1](../../../../../doc/efm32pg1-rm.pdf#page=494).
    pub fn with_sms_delay(mut self, enabled: bool) -> Self {
        self.sms_delay = enabled;
        self
    }
}

/// SPI Errors
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SpiError {
    /// Tx underflow
    TxUnderflow,
    /// Rx underflow
    RxUnderflow,
    /// SPI peripheral is busy
    Busy,
    /// TX Error
    Tx,
    /// RX Error
    Rx,
    /// TX and RX Error
    TxRx,
    /// SPI DMA error
    Dma(DmaError),
}

impl From<DmaError> for SpiError {
    fn from(value: DmaError) -> Self {
        Self::Dma(value)
    }
}

impl Error for SpiError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

// Implementations for `ErrorType` to be used by `SpiBus` `embedded-hal` trait
impl<'d, T: UsartInstance> ErrorType for SpiBlocking<'d, T> {
    type Error = SpiError;
}

impl<'d, T: UsartInstance> SpiBus<u8> for SpiBlocking<'d, T> {
    fn read(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.transfer(words, &[])
    }

    fn write(&mut self, words: &[u8]) -> Result<(), Self::Error> {
        let (pairs, last) = words.as_chunks();
        for &[b0, b1] in pairs {
            self.make_space()?;
            self.send_double(b0, b1);
        }
        if let &[b0] = last {
            self.make_space()?;
            self.send(b0);
        }

        Ok(())
    }

    fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Self::Error> {
        self.discard_received()?;

        let len = max(read.len(), write.len());
        let to_send = |i| write.get(i).copied().unwrap_or(TX_FILLER_BYTE);
        let mut store = |i, received| {
            if let Some(byte) = read.get_mut(i) {
                *byte = received;
            }
        };

        for i in (1..len).step_by(2) {
            self.send_double(to_send(i - 1), to_send(i));
            let [b0, b1] = self.receive_double()?;
            store(i - 1, b0);
            store(i, b1);
        }
        if len % 2 == 1 {
            self.send(to_send(len - 1));
            store(len - 1, self.receive()?);
        }

        Ok(())
    }

    fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.discard_received()?;

        let (pairs, last) = words.as_chunks_mut();
        for pair in pairs {
            let [b0, b1] = *pair;
            self.send_double(b0, b1);
            *pair = self.receive_double()?;
        }
        if let [b0] = last {
            self.send(*b0);
            *b0 = self.receive()?;
        }

        Ok(())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.discard_received()?;

        // The transmitter ends half a clock cycle after the last sample. `TXC` can't be used here, since it's only set
        // once something was sent. `TXIDLE` is still set right after a write to the TX buffer, but the transmitter has
        // started if all the bytes were received.
        let usart_p = self.low_level.peri.regs();
        wait_until(|| usart_p.status().read().txidle(), SpiError::TxUnderflow)
    }
}

/// Marker trait to enforce which (output) pins can be used as an SPI Clock output.
///
/// This trait is implemented privately in this module for select pins specified in the
/// [Data Sheet - page 85](../../../../../doc/efm32pg1-datasheet.pdf#page=85), and it is used to constrain the type of the `pin_clk`
/// parameter passed to the `Config::new()` function used to build an `Spi` driver.
///
/// Note: if you try to create an `Spi` instance and get a compiler error like
/// ```text
///     the trait `efm32_s1_hal::spi::UsartClkPin` is not implemented for
///     `efm32_s1_hal::gpio::Pin<'D', 8, efm32_s1_hal::gpio::Input>`, which is required by
///     `efm32_s1_hal::usart::spi::Spi::new<efm32_s1_hal::crate::pac::USART1, _, _, _>`
/// ```
///
/// then it's probably the case that you're trying to use a Pin as an SPI Clock pin when that pin is not available
/// to the `usart` peripheral as a CLK pin.
///
/// Please consult the [Data Sheet - page 85](../../../../../doc/efm32pg1-datasheet.pdf#page=85) (`US0_CLK` or `US1_CLK` Alternate
/// Functionality) to see which pins can be used as SPI clock pins.
pub trait UsartClkPin: Pin {
    /// Value to be written to USARTn_ROUTELOC0 to select the pin which wil function as the CLK pin
    /// `Pin` types which can function as CLK pins will implement this trait
    fn loc(&self) -> u8;
}

/// Implement the `UsartClkPin` trait for the `US0_CLK`/`US1_CLK` alternate function.
/// See [Data Sheet](../../../../../doc/efm32pg1-datasheet.pdf#page=86).
macro_rules! impl_clock_loc {
    ($loc:literal, $pin:ident) => {
        impl UsartClkPin for crate::peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_clock_loc!(0, PA2);
impl_clock_loc!(1, PA3);
impl_clock_loc!(2, PA4);
impl_clock_loc!(3, PA5);
impl_clock_loc!(4, PB11);
impl_clock_loc!(5, PB12);
impl_clock_loc!(6, PB13);
impl_clock_loc!(7, PB14);
impl_clock_loc!(8, PB15);
impl_clock_loc!(9, PC6);
impl_clock_loc!(10, PC7);
impl_clock_loc!(11, PC8);
impl_clock_loc!(12, PC9);
impl_clock_loc!(13, PC10);
impl_clock_loc!(14, PC11);
impl_clock_loc!(15, PD9);
impl_clock_loc!(16, PD10);
impl_clock_loc!(17, PD11);
impl_clock_loc!(18, PD12);
impl_clock_loc!(19, PD13);
impl_clock_loc!(20, PD14);
impl_clock_loc!(21, PD15);
impl_clock_loc!(22, PF0);
impl_clock_loc!(23, PF1);
impl_clock_loc!(24, PF2);
impl_clock_loc!(25, PF3);
impl_clock_loc!(26, PF4);
impl_clock_loc!(27, PF5);
impl_clock_loc!(28, PF6);
impl_clock_loc!(29, PF7);
impl_clock_loc!(30, PA0);
impl_clock_loc!(31, PA1);

/// Marker trait to enforce which (output) pins can be used as an SPI Tx output.
///
/// This trait is implemented privately in this module for select pins specified in the
/// [Data Sheet - page 85](../../../../../doc/efm32pg1-datasheet.pdf#page=85), and it is used to constrain the type of the `pin_tx`
/// parameter passed to the `Config::new()` function used to build an `Spi` driver.
///
/// Note: if you try to create an `Spi` instance and get a compiler error like
/// ```text
///     the trait `efm32_s1_hal::spi::UsartTxPin` is not implemented for
///     `efm32_s1_hal::gpio::Pin<'D', 8, efm32_s1_hal::gpio::Input>`, which is required by
///     `efm32_s1_hal::usart::spi::Spi::new<efm32_s1_hal::crate::pac::USART1, _, _, _>`
/// ```
///
/// then it's probably the case that you're trying to use a Pin as an SPI Tx pin when that pin is not available
/// to the `usart` peripheral as a TX pin.
///
/// Please consult the [Data Sheet - page 85](../../../../../doc/efm32pg1-datasheet.pdf#page=85) (`US0_TX` or `US1_TX` Alternate
/// Functionality) to see which pins can be used as SPI Tx pins.
pub trait UsartTxPin: Pin {
    /// Value to be written to USARTn_ROUTELOC0 to select the pin which wil function as the TX pin
    /// `Pin` types which can function as TX pins will implement this trait
    fn loc(&self) -> u8;
}

/// Implement the `UsartTxPin` trait for the `US0_TX`/`US1_TX` alternate function.
/// See [Data Sheet](../../../../../doc/efm32pg1-datasheet.pdf#page=86).
macro_rules! impl_tx_loc {
    ($loc:literal, $pin:ident) => {
        impl UsartTxPin for crate::peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_tx_loc!(0, PA0);
impl_tx_loc!(1, PA1);
impl_tx_loc!(2, PA2);
impl_tx_loc!(3, PA3);
impl_tx_loc!(4, PA4);
impl_tx_loc!(5, PA5);
impl_tx_loc!(6, PB11);
impl_tx_loc!(7, PB12);
impl_tx_loc!(8, PB13);
impl_tx_loc!(9, PB14);
impl_tx_loc!(10, PB15);
impl_tx_loc!(11, PC6);
impl_tx_loc!(12, PC7);
impl_tx_loc!(13, PC8);
impl_tx_loc!(14, PC9);
impl_tx_loc!(15, PC10);
impl_tx_loc!(16, PC11);
impl_tx_loc!(17, PD9);
impl_tx_loc!(18, PD10);
impl_tx_loc!(19, PD11);
impl_tx_loc!(20, PD12);
impl_tx_loc!(21, PD13);
impl_tx_loc!(22, PD14);
impl_tx_loc!(23, PD15);
impl_tx_loc!(24, PF0);
impl_tx_loc!(25, PF1);
impl_tx_loc!(26, PF2);
impl_tx_loc!(27, PF3);
impl_tx_loc!(28, PF4);
impl_tx_loc!(29, PF5);
impl_tx_loc!(30, PF6);
impl_tx_loc!(31, PF7);

/// Marker trait to enforce which (input) pins can be used as an SPI Rx input.
///
/// This trait is implemented privately in this module for select pins specified in the
/// [Data Sheet - page 86](../../../../../doc/efm32pg1-datasheet.pdf#page=86), and it is used to constrain the type of the `pin_rx`
/// parameter passed to the `Config::new()` function used to build an `Spi` driver.
///
/// Note: if you try to create an `Spi` instance and get a compiler error like
/// ```sh
///     the trait `efm32_s1_hal::spi::UsartRxPin` is not implemented for
///     `efm32_s1_hal::gpio::Pin<'D', 8, efm32_s1_hal::gpio::Input>`, which is required by
///     `efm32_s1_hal::usart::spi::Spi::new<efm32_s1_hal::crate::pac::USART1, _, _, _>`
/// ```
///
/// then it's probably the case that you're trying to use a Pin as an SPI Rx pin when that pin is not available
/// to the `usart` peripheral as a RX pin.
///
/// Please consult the [Data Sheet - page 86](../../../../../doc/efm32pg1-datasheet.pdf#page=86) (`US0_RX` or `US1_RX` Alternate
/// Functionality) to see which pins can be used as SPI Rx pins.
pub trait UsartRxPin: Pin {
    /// Value to be written to USARTn_ROUTELOC0 to select the pin which wil function as the RX pin
    /// `Pin` types which can function as RX pins will implement this trait
    fn loc(&self) -> u8;
}

/// Implement the `UsartRxPin` trait for the `US0_RX`/`US1_RX` alternate function.
/// See [Data Sheet](../../../../../doc/efm32pg1-datasheet.pdf#page=86).
macro_rules! impl_rx_loc {
    ($loc:literal, $pin:ident) => {
        impl UsartRxPin for crate::peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_rx_loc!(0, PA1);
impl_rx_loc!(1, PA2);
impl_rx_loc!(2, PA3);
impl_rx_loc!(3, PA4);
impl_rx_loc!(4, PA5);
impl_rx_loc!(5, PB11);
impl_rx_loc!(6, PB12);
impl_rx_loc!(7, PB13);
impl_rx_loc!(8, PB14);
impl_rx_loc!(9, PB15);
impl_rx_loc!(10, PC6);
impl_rx_loc!(11, PC7);
impl_rx_loc!(12, PC8);
impl_rx_loc!(13, PC9);
impl_rx_loc!(14, PC10);
impl_rx_loc!(15, PC11);
impl_rx_loc!(16, PD9);
impl_rx_loc!(17, PD10);
impl_rx_loc!(18, PD11);
impl_rx_loc!(19, PD12);
impl_rx_loc!(20, PD13);
impl_rx_loc!(21, PD14);
impl_rx_loc!(22, PD15);
impl_rx_loc!(23, PF0);
impl_rx_loc!(24, PF1);
impl_rx_loc!(25, PF2);
impl_rx_loc!(26, PF3);
impl_rx_loc!(27, PF4);
impl_rx_loc!(28, PF5);
impl_rx_loc!(29, PF6);
impl_rx_loc!(30, PF7);
impl_rx_loc!(31, PA0);

/// Marker trait to enforce which (output) pins can be used as an SPI CS output.
///
/// TODO: this is not actually used when instantiating an SPI. Should it?
///
/// Please consult the [Data Sheet - page 85](../../../../../doc/efm32pg1-datasheet.pdf#page=85) (`US0_CS` or `US1_CS` Alternate
/// Functionality) to see which pins can be used as SPI CS pins.
pub trait UsartCsPin: Pin {
    /// Value to be written to USARTn_ROUTELOC0 to select the pin which wil function as the CS/SS pin
    /// `Pin` types which can function as CS/SS pins will implement this trait
    fn loc(&self) -> u8;
}

/// Implement the `UsartCsPin` trait for the `US0_CS`/`US1_CS` alternate function.
/// See [Data Sheet](../../../../../doc/efm32pg1-datasheet.pdf#page=86).
macro_rules! impl_cs_loc {
    ($loc:literal, $pin:ident) => {
        impl UsartCsPin for crate::peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_cs_loc!(0, PA3);
impl_cs_loc!(1, PA4);
impl_cs_loc!(2, PA5);
impl_cs_loc!(3, PB11);
impl_cs_loc!(4, PB12);
impl_cs_loc!(5, PB13);
impl_cs_loc!(6, PB14);
impl_cs_loc!(7, PB15);
impl_cs_loc!(8, PC6);
impl_cs_loc!(9, PC7);
impl_cs_loc!(10, PC8);
impl_cs_loc!(11, PC9);
impl_cs_loc!(12, PC10);
impl_cs_loc!(13, PC11);
impl_cs_loc!(14, PD9);
impl_cs_loc!(15, PD10);
impl_cs_loc!(16, PD11);
impl_cs_loc!(17, PD12);
impl_cs_loc!(18, PD13);
impl_cs_loc!(19, PD14);
impl_cs_loc!(20, PD15);
impl_cs_loc!(21, PF0);
impl_cs_loc!(22, PF1);
impl_cs_loc!(23, PF2);
impl_cs_loc!(24, PF3);
impl_cs_loc!(25, PF4);
impl_cs_loc!(26, PF5);
impl_cs_loc!(27, PF6);
impl_cs_loc!(28, PF7);
impl_cs_loc!(29, PA0);
impl_cs_loc!(30, PA1);
impl_cs_loc!(31, PA2);
