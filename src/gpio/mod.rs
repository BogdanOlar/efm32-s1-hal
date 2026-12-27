//! General Purpose Input / Output
//!
//! Each GPIO pin of the package is a singleton in [`crate::Peripherals`] (`p.PF4`, `p.PC6`, ...). The pins that exist
//! depend on the package, selected with the `qfn32` or `qfn48` feature flags. The debug pins `PF0`..`PF3` are only
//! available through [`debug::release`], with the `use_debug_pins_as_gpio` feature flag.
//!
//! A pin is used through one of the drivers in this module, which take the pin (`p.PF4`, or `p.PF4.reborrow()` to
//! get it back later) and configure its mode. Dropping a driver disconnects the pin.
//!
//! | Driver              | Mode                                                                        |
//! |---------------------|-----------------------------------------------------------------------------|
//! | [`Input`]           | Input, with optional pull-up or pull-down and glitch filter                 |
//! | [`Output`]          | Push-pull output                                                            |
//! | [`OutputOpenDrain`] | Open-drain (wired-and) output, with optional pull-up; the level can be read |
//! | [`Flex`]            | Any mode, changed at runtime (also open-source and analog)                  |
//! | [`exti::ExtiInput`] | Input bound to an external interrupt                                        |
//!
//! ```rust,no_run
//! let p = efm32_s1_hal::init(Default::default());
//!
//! let mut led = Output::new(p.PF4, Level::Low, Drive::Primary);
//! let btn = Input::new(p.PF6, Pull::None);
//!
//! if btn.is_low() {
//!     led.set_high();
//! }
//! ```
//!
//! Driver constructors take any pin (`Peri<'d, impl Pin>`). A pin can also be type-erased into an [`AnyPin`]
//! (`p.PF4.into()`), so that different pins have the same type, for example to store them in an array.
//!
//! # Ports
//!
//! Drive strength, slew rate and data-in disable are configured per port, for all the pins of that port. Each port has
//! two sets of these settings: the primary one, and an alternate one. Outputs choose which set they use with
//! [`Drive`]. The port settings are configured with [`Gpio`]:
//!
//! ```rust,no_run
//! let mut gpio = Gpio::new(p.Gpio);
//! gpio.port_f.set_drive_strength(DriveStrength::Strong);
//! gpio.port_f.set_drive_strength_alt(DriveStrength::Weak);
//!
//! let led0 = Output::new(p.PF4, Level::Low, Drive::Primary); // strong
//! let led1 = Output::new(p.PF5, Level::Low, Drive::Alternate); // weak
//! ```

#[cfg(feature = "use_debug_pins_as_gpio")]
pub mod debug;
pub mod exti;
pub mod port;

pub use port::{DataInCtrl, DriveSlewRate, DriveStrength, Port, PortId};

use crate::{SingleCycleRMW, pac::gpio::vals::Mode, peripherals};
use core::convert::Infallible;
use embassy_hal_internal::{Peri, PeripheralType};
use embedded_hal::digital::{self, ErrorKind};

/// Enable the GPIO clock. Called by [`crate::init`].
pub(crate) fn init() {
    crate::pac::CMU.hfbusclken0().modify(|w| w.set_gpio(true));
}

/// Port-wide GPIO settings
///
/// See the [Ports](crate::gpio#ports) section.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Gpio<'d> {
    /// Port A settings
    pub port_a: Port<'A'>,
    /// Port B settings
    pub port_b: Port<'B'>,
    /// Port C settings
    pub port_c: Port<'C'>,
    /// Port D settings
    pub port_d: Port<'D'>,
    /// Port F settings
    pub port_f: Port<'F'>,
    _peri: Peri<'d, peripherals::Gpio>,
}

impl<'d> Gpio<'d> {
    /// Take the port-wide settings of all GPIO ports
    pub fn new(peri: Peri<'d, peripherals::Gpio>) -> Self {
        Self {
            port_a: Port::new(),
            port_b: Port::new(),
            port_c: Port::new(),
            port_d: Port::new(),
            port_f: Port::new(),
            _peri: peri,
        }
    }
}

/// Digital level of a pin
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Level {
    /// Low
    Low,
    /// High
    High,
}

impl From<bool> for Level {
    fn from(val: bool) -> Self {
        match val {
            true => Self::High,
            false => Self::Low,
        }
    }
}

impl From<Level> for bool {
    fn from(level: Level) -> bool {
        match level {
            Level::Low => false,
            Level::High => true,
        }
    }
}

/// Pull resistor of an input
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Pull {
    /// No pull resistor
    None,
    /// Pull-up
    Up,
    /// Pull-down
    Down,
}

/// Which of the port's two drive settings (strength, slew rate) an output uses
///
/// See the [Ports](crate::gpio#ports) section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Drive {
    /// The port's primary settings (`DRIVESTRENGTH`, `SLEWRATE`)
    Primary,
    /// The port's alternate settings (`DRIVESTRENGTHALT`, `SLEWRATEALT`)
    Alternate,
}

/// Pin number: `port * 16 + pin`, where `port` is the [`PortId`] value (port `F` is 5)
pub type PinNumber = u8;

pub(crate) trait SealedPin {
    fn pin_port(&self) -> PinNumber;

    #[inline]
    fn _pin(&self) -> u8 {
        self.pin_port() % 16
    }

    #[inline]
    fn _port(&self) -> PortId {
        PortId::from_u8_unchecked(self.pin_port() / 16)
    }

    /// The registers of the pin's port
    ///
    /// The PAC exposes the ports as an array of register blocks indexed by port number, which is `pin_port / 16`.
    #[inline]
    fn block(&self) -> crate::pac::gpio::Port {
        crate::pac::GPIO.port((self.pin_port() / 16) as usize)
    }

    /// Set the pin's mode, its `DOUT` bit (output level, or pull direction and filter for inputs) when given, and its
    /// over-voltage tolerance
    fn set_mode(&self, mode: Mode, dout: Option<bool>, ovt: bool) {
        let pin = self._pin();
        let n = (pin % 8) as usize;
        let block = self.block();

        critical_section::with(|_| {
            // Set `DOUT` before the mode, so that the pin doesn't glitch into the previous pull direction or level
            match dout {
                Some(true) => self.set_high(),
                Some(false) => self.set_low(),
                None => {}
            }
            // `OVTDIS` disables the over-voltage tolerance
            match ovt {
                true => block.ovtdis().sc_clear(1 << pin),
                false => block.ovtdis().sc_set(1 << pin),
            }
            match pin < 8 {
                true => block.model().modify(|w| w.set_mode(n, mode)),
                false => block.modeh().modify(|w| w.set_mode(n, mode)),
            }
        });
    }

    /// Set the pin's `DOUT` bit
    #[inline]
    fn set_high(&self) {
        self.block().dout().sc_set(1 << self._pin());
    }

    /// Clear the pin's `DOUT` bit
    #[inline]
    fn set_low(&self) {
        self.block().dout().sc_clear(1 << self._pin());
    }

    /// Toggle the pin's `DOUT` bit
    #[inline]
    fn toggle(&self) {
        self.block()
            .douttgl()
            .write_value(crate::pac::gpio::regs::Douttgl(1 << self._pin()));
    }

    /// The pin's `DOUT` bit
    #[inline]
    fn dout(&self) -> bool {
        self.block().dout().read().0 & (1 << self._pin()) != 0
    }

    /// The pin's `DIN` bit (always `false` if data in is disabled for the port)
    #[inline]
    fn din(&self) -> bool {
        self.block().din().read().0 & (1 << self._pin()) != 0
    }
}

/// GPIO pin trait
///
/// Implemented by each pin singleton (`peripherals::PF4`, ...) and by [`AnyPin`].
#[allow(private_bounds)]
pub trait Pin: PeripheralType + Into<AnyPin> + SealedPin + Sized + 'static {
    /// Number of the pin within its port (0..15)
    #[inline]
    fn pin(&self) -> u8 {
        self._pin()
    }

    /// Port of the pin
    #[inline]
    fn port(&self) -> PortId {
        self._port()
    }
}

/// Type-erased GPIO pin
///
/// Any pin converts into an `AnyPin` (`p.PF4.into()`), which stores the port and pin number at runtime. An `AnyPin`
/// can be used with the GPIO drivers ([`Flex`], [`Input`], [`Output`], ...), but not with peripheral drivers, which
/// check at compile time that a pin can be routed to them.
pub struct AnyPin {
    pin_port: PinNumber,
}

impl AnyPin {
    /// Unsafely create an `AnyPin` from a pin number
    ///
    /// # Safety
    ///
    /// You must ensure that only one instance of a pin is in use at a time, and that `pin_port` (`port * 16 + pin`)
    /// is a pin of the package.
    pub const unsafe fn steal(pin_port: PinNumber) -> Peri<'static, Self> {
        unsafe { Peri::new_unchecked(Self { pin_port }) }
    }
}

embassy_hal_internal::impl_peripheral!(AnyPin);

impl SealedPin for AnyPin {
    #[inline]
    fn pin_port(&self) -> PinNumber {
        self.pin_port
    }
}

impl Pin for AnyPin {}

impl core::fmt::Debug for AnyPin {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "P{}{}", char::from(self._port()), self._pin())
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for AnyPin {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "P{}{}", char::from(self._port()), self._pin())
    }
}

/// Implement [`Pin`] and [`exti::ExtiPin`] for each pin singleton
macro_rules! impl_pins {
    ($(($name:ident, $port:ident, $pin:literal, $group:ident)),* $(,)?) => {
        $(
            impl SealedPin for peripherals::$name {
                #[inline]
                fn pin_port(&self) -> PinNumber {
                    PortId::$port as u8 * 16 + $pin
                }
            }

            impl Pin for peripherals::$name {}

            impl From<peripherals::$name> for AnyPin {
                fn from(val: peripherals::$name) -> Self {
                    Self {
                        pin_port: val.pin_port(),
                    }
                }
            }

            impl exti::ExtiPin for peripherals::$name {
                type Group = exti::$group;
            }
        )*
    };
}

impl_pins!(
    (PA0, A, 0, Group0),
    (PA1, A, 1, Group0),
    (PA2, A, 2, Group0),
    (PA3, A, 3, Group0),
    (PA4, A, 4, Group1),
    (PA5, A, 5, Group1),
    (PB11, B, 11, Group2),
    (PB12, B, 12, Group3),
    (PB13, B, 13, Group3),
    (PB14, B, 14, Group3),
    (PB15, B, 15, Group3),
    (PC6, C, 6, Group1),
    (PC7, C, 7, Group1),
    (PC8, C, 8, Group2),
    (PC9, C, 9, Group2),
    (PC10, C, 10, Group2),
    (PC11, C, 11, Group2),
    (PD9, D, 9, Group2),
    (PD10, D, 10, Group2),
    (PD11, D, 11, Group2),
    (PD12, D, 12, Group3),
    (PD13, D, 13, Group3),
    (PD14, D, 14, Group3),
    (PD15, D, 15, Group3),
    (PF0, F, 0, Group0),
    (PF1, F, 1, Group0),
    (PF2, F, 2, Group0),
    (PF3, F, 3, Group0),
    (PF4, F, 4, Group1),
    (PF5, F, 5, Group1),
    (PF6, F, 6, Group1),
    (PF7, F, 7, Group1),
);

/// GPIO pin whose mode can be changed at runtime
///
/// The pin keeps its current mode (disabled after reset) until one of the `set_as_*` methods is called. Dropping the
/// `Flex` disconnects the pin.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Flex<'d> {
    pub(crate) pin: Peri<'d, AnyPin>,
}

impl<'d> Flex<'d> {
    /// Wrap the pin in a `Flex`
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>) -> Self {
        Self { pin: pin.into() }
    }

    /// Put the pin into input mode
    ///
    /// `filter` enables the glitch suppression filter (`INPUT` with `DOUT` set, or `INPUTPULLFILTER`).
    pub fn set_as_input(&mut self, pull: Pull, filter: bool) {
        let (mode, dout) = match (pull, filter) {
            (Pull::None, false) => (Mode::Input, false),
            (Pull::None, true) => (Mode::Input, true),
            (Pull::Up, false) => (Mode::Inputpull, true),
            (Pull::Up, true) => (Mode::Inputpullfilter, true),
            (Pull::Down, false) => (Mode::Inputpull, false),
            (Pull::Down, true) => (Mode::Inputpullfilter, false),
        };
        self.pin.set_mode(mode, Some(dout), true);
    }

    /// Put the pin into push-pull output mode
    ///
    /// The output level is not changed: set it with [`Flex::set_level`] beforehand.
    pub fn set_as_output(&mut self, drive: Drive) {
        let mode = match drive {
            Drive::Primary => Mode::Pushpull,
            Drive::Alternate => Mode::Pushpullalt,
        };
        self.pin.set_mode(mode, None, true);
    }

    /// Put the pin into open-drain (wired-and) output mode
    ///
    /// The level of the line can still be read. `filter` enables the input glitch suppression filter. The output level
    /// is not changed: set it with [`Flex::set_level`] beforehand.
    pub fn set_as_output_open_drain(&mut self, drive: Drive, pull_up: bool, filter: bool) {
        let mode = match (drive, pull_up, filter) {
            (Drive::Primary, false, false) => Mode::Wiredand,
            (Drive::Primary, false, true) => Mode::Wiredandfilter,
            (Drive::Primary, true, false) => Mode::Wiredandpullup,
            (Drive::Primary, true, true) => Mode::Wiredandpullupfilter,
            (Drive::Alternate, false, false) => Mode::Wiredandalt,
            (Drive::Alternate, false, true) => Mode::Wiredandaltfilter,
            (Drive::Alternate, true, false) => Mode::Wiredandaltpullup,
            (Drive::Alternate, true, true) => Mode::Wiredandaltpullupfilter,
        };
        self.pin.set_mode(mode, None, true);
    }

    /// Put the pin into open-source (wired-or) output mode
    ///
    /// This mode always uses the port's primary drive settings. The output level is not changed: set it with
    /// [`Flex::set_level`] beforehand.
    pub fn set_as_output_open_source(&mut self, pull_down: bool) {
        let mode = match pull_down {
            false => Mode::Wiredor,
            true => Mode::Wiredorpulldown,
        };
        self.pin.set_mode(mode, None, true);
    }

    /// Put the pin into analog mode, for use with the ADC, ACMP, IDAC, ...
    ///
    /// The pin is disabled, and its over-voltage tolerance is disabled to reduce the analog distortion.
    pub fn set_as_analog(&mut self) {
        self.pin.set_mode(Mode::Disabled, Some(false), false);
    }

    /// Disconnect the pin (disabled, no pull resistor)
    ///
    /// This is the lowest-power state, and the mode after reset.
    pub fn set_as_disconnected(&mut self) {
        self.pin.set_mode(Mode::Disabled, Some(false), true);
    }

    /// Disconnect the pin, with the pull-up resistor enabled
    pub fn set_as_disconnected_pull_up(&mut self) {
        self.pin.set_mode(Mode::Disabled, Some(true), true);
    }

    /// Get whether the pin input level is high
    ///
    /// Always `false` if the pin is not in an input mode, or if data in is disabled for the pin's port.
    #[inline]
    pub fn is_high(&self) -> bool {
        self.pin.din()
    }

    /// Get whether the pin input level is low
    #[inline]
    pub fn is_low(&self) -> bool {
        !self.is_high()
    }

    /// Get the pin input level
    #[inline]
    pub fn get_level(&self) -> Level {
        self.is_high().into()
    }

    /// Get whether the output level is set to high
    #[inline]
    pub fn is_set_high(&self) -> bool {
        self.pin.dout()
    }

    /// Get whether the output level is set to low
    #[inline]
    pub fn is_set_low(&self) -> bool {
        !self.is_set_high()
    }

    /// Get the output level
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.is_set_high().into()
    }

    /// Set the output as high
    #[inline]
    pub fn set_high(&mut self) {
        self.pin.set_high();
    }

    /// Set the output as low
    #[inline]
    pub fn set_low(&mut self) {
        self.pin.set_low();
    }

    /// Set the output level
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        match level {
            Level::Low => self.set_low(),
            Level::High => self.set_high(),
        }
    }

    /// Toggle the output level
    #[inline]
    pub fn toggle(&mut self) {
        self.pin.toggle();
    }
}

impl<'d> Drop for Flex<'d> {
    fn drop(&mut self) {
        self.set_as_disconnected();
    }
}

/// GPIO input driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Input<'d> {
    pub(crate) pin: Flex<'d>,
}

impl<'d> Input<'d> {
    /// Create an input driver
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, pull: Pull) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_as_input(pull, false);
        Self { pin }
    }

    /// Create an input driver, with the glitch suppression filter enabled
    #[inline]
    pub fn new_with_filter(pin: Peri<'d, impl Pin>, pull: Pull) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_as_input(pull, true);
        Self { pin }
    }

    /// Get whether the pin input level is high
    #[inline]
    pub fn is_high(&self) -> bool {
        self.pin.is_high()
    }

    /// Get whether the pin input level is low
    #[inline]
    pub fn is_low(&self) -> bool {
        self.pin.is_low()
    }

    /// Get the pin input level
    #[inline]
    pub fn get_level(&self) -> Level {
        self.pin.get_level()
    }
}

/// GPIO push-pull output driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Output<'d> {
    pub(crate) pin: Flex<'d>,
}

impl<'d> Output<'d> {
    /// Create a push-pull output driver, starting at the `initial` level
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, initial: Level, drive: Drive) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_level(initial);
        pin.set_as_output(drive);
        Self { pin }
    }

    /// Set the output as high
    #[inline]
    pub fn set_high(&mut self) {
        self.pin.set_high();
    }

    /// Set the output as low
    #[inline]
    pub fn set_low(&mut self) {
        self.pin.set_low();
    }

    /// Set the output level
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        self.pin.set_level(level);
    }

    /// Get whether the output level is set to high
    #[inline]
    pub fn is_set_high(&self) -> bool {
        self.pin.is_set_high()
    }

    /// Get whether the output level is set to low
    #[inline]
    pub fn is_set_low(&self) -> bool {
        self.pin.is_set_low()
    }

    /// Get the output level
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.pin.get_output_level()
    }

    /// Toggle the output level
    #[inline]
    pub fn toggle(&mut self) {
        self.pin.toggle();
    }
}

/// GPIO open-drain (wired-and) output driver
///
/// The level of the line can be read with [`OutputOpenDrain::is_high`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct OutputOpenDrain<'d> {
    pub(crate) pin: Flex<'d>,
}

impl<'d> OutputOpenDrain<'d> {
    /// Create an open-drain output driver, starting at the `initial` level
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, initial: Level, drive: Drive, pull_up: bool) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_level(initial);
        pin.set_as_output_open_drain(drive, pull_up, false);
        Self { pin }
    }

    /// Get whether the line level is high
    #[inline]
    pub fn is_high(&self) -> bool {
        self.pin.is_high()
    }

    /// Get whether the line level is low
    #[inline]
    pub fn is_low(&self) -> bool {
        self.pin.is_low()
    }

    /// Get the line level
    #[inline]
    pub fn get_level(&self) -> Level {
        self.pin.get_level()
    }

    /// Release the line (high, unless another device pulls it low)
    #[inline]
    pub fn set_high(&mut self) {
        self.pin.set_high();
    }

    /// Pull the line low
    #[inline]
    pub fn set_low(&mut self) {
        self.pin.set_low();
    }

    /// Set the output level
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        self.pin.set_level(level);
    }

    /// Get whether the output level is set to high
    #[inline]
    pub fn is_set_high(&self) -> bool {
        self.pin.is_set_high()
    }

    /// Get whether the output level is set to low
    #[inline]
    pub fn is_set_low(&self) -> bool {
        self.pin.is_set_low()
    }

    /// Get the output level
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.pin.get_output_level()
    }

    /// Toggle the output level
    #[inline]
    pub fn toggle(&mut self) {
        self.pin.toggle();
    }
}

/// Implement the `embedded-hal` digital traits for a driver
macro_rules! impl_digital {
    (@input $driver:ident) => {
        impl<'d> digital::InputPin for $driver<'d> {
            #[inline]
            fn is_high(&mut self) -> Result<bool, Self::Error> {
                Ok((*self).is_high())
            }

            #[inline]
            fn is_low(&mut self) -> Result<bool, Self::Error> {
                Ok((*self).is_low())
            }
        }
    };
    (@output $driver:ident) => {
        impl<'d> digital::OutputPin for $driver<'d> {
            #[inline]
            fn set_high(&mut self) -> Result<(), Self::Error> {
                self.set_high();
                Ok(())
            }

            #[inline]
            fn set_low(&mut self) -> Result<(), Self::Error> {
                self.set_low();
                Ok(())
            }
        }

        impl<'d> digital::StatefulOutputPin for $driver<'d> {
            #[inline]
            fn is_set_high(&mut self) -> Result<bool, Self::Error> {
                Ok((*self).is_set_high())
            }

            #[inline]
            fn is_set_low(&mut self) -> Result<bool, Self::Error> {
                Ok((*self).is_set_low())
            }

            #[inline]
            fn toggle(&mut self) -> Result<(), Self::Error> {
                self.toggle();
                Ok(())
            }
        }
    };
    ($driver:ident: $($kind:ident),+) => {
        impl<'d> digital::ErrorType for $driver<'d> {
            type Error = Infallible;
        }

        $(impl_digital!(@$kind $driver);)+
    };
}

impl_digital!(Input: input);
impl_digital!(Output: output);
impl_digital!(OutputOpenDrain: input, output);
impl_digital!(Flex: input, output);

/// GPIO module errors
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum GpioError {
    /// Conversion of the given u8 to a [`port::DriveSlewRate`] failed
    InvalidSlewRate(u8),

    /// The debug pins (`PF0`..`PF3`) are still enabled, for example because a debugger is attached
    DebugPinsEnabled,

    /// Failed to convert a literal representation of port id to a [`port::PortId`]
    InvalidPortId(u8),

    /// Failed to convert a literal representation of port id to a [`port::PortId`]
    InvalidPortIdLabel(char),

    /// The external interrupt id is invalid
    InvalidExiValue(u8),
}

impl digital::Error for GpioError {
    fn kind(&self) -> digital::ErrorKind {
        ErrorKind::Other
    }
}
