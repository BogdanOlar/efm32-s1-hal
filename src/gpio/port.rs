//! GPIO Port
//!
//! Set port-wide configurations for each port
//!
//! Note that the `set_din_dis()` method is not available on port `F` unless the `use_debug_pins_as_gpio` crate feature
//! is enabled. This protects the debug pins, which are all on this port, from being accidentally disabled: Data In
//! Disable also disables the inputs of the debug pins, which cuts off the debugger until the next reset.
//!
//! When the `use_debug_pins_as_gpio` feature is enabled, port `F` provides a fallible `set_din_dis()` method, which
//! only succeeds once the debug pins have been released as GPIO pins with [`crate::gpio::debug::release`].

#[cfg(feature = "use_debug_pins_as_gpio")]
use crate::gpio::debug::debug_pins_enabled;
use crate::{Sealed, gpio::Error, peripherals};
use embassy_hal_internal::Peri;

impl peripherals::Gpio {
    #[inline(always)]
    fn regs(&self) -> crate::pac::gpio::Gpio {
        crate::pac::GPIO
    }
}

/// Generic port type
///
/// - `P` is port name: `A` for GPIOA, `B` for GPIOB, etc.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Port<'d, const P: char> {
    peri: Peri<'d, peripherals::Gpio>,
}

impl<'d, const P: char> Port<'d, P>
where
    Port<'d, P>: Sealed,
{
    /// Construct a new `Port` with the given generic parameter `P` identifier (`A` for GPIOA, `B` for GPIOB, etc.)
    fn new(peri: &Peri<'d, peripherals::Gpio>) -> Self {
        Self {
            // SAFETY: each port only uses its own registers
            peri: unsafe { peri.clone_unchecked() },
        }
    }

    /// Port id, evaluated at compile time (an invalid `P` fails the build)
    const ID: PortId = PortId::from_char_unchecked(P);

    /// Get the port id
    pub fn id(&self) -> PortId {
        Self::ID
    }

    /// The memory mapped registers of this port
    ///
    /// The PAC exposes the ports as an array of register blocks indexed by port number, which is `PortId`'s
    /// discriminant.
    #[inline(always)]
    fn regs(&self) -> crate::pac::gpio::Port {
        self.peri.regs().port(Self::ID as usize)
    }

    /// Set the Data In Disable setting of this port (not in Alternate Mode), without checking for the debug pins
    fn set_din_dis_unchecked(&mut self, din_dis: DataInCtrl) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_din_dis(matches!(din_dis, DataInCtrl::Disabled)));
    }

    /// Get the Drive Strength setting of this port (not in Alternate Mode)
    pub fn drive_strength(&self) -> DriveStrength {
        match self.regs().ctrl().read().drive_strength() {
            true => DriveStrength::Weak,
            false => DriveStrength::Strong,
        }
    }

    /// Get the Alternate Drive Strength setting of this port
    pub fn drive_strength_alt(&self) -> DriveStrength {
        match self.regs().ctrl().read().drive_strength_alt() {
            true => DriveStrength::Weak,
            false => DriveStrength::Strong,
        }
    }

    /// Set the Drive Strength setting of this port (not in Alternate Mode)
    pub fn set_drive_strength(&mut self, drive_strength: DriveStrength) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_drive_strength(matches!(drive_strength, DriveStrength::Weak)));
    }

    /// Set the Alternate Drive Strength setting of this port
    pub fn set_drive_strength_alt(&mut self, drive_strength: DriveStrength) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_drive_strength_alt(matches!(drive_strength, DriveStrength::Weak)));
    }

    /// Get the Slew Rate setting of this port (not in Alternate Mode). Higher values represent faster slewrates.
    pub fn slew_rate(&self) -> DriveSlewRate {
        DriveSlewRate::from_u8_unchecked(self.regs().ctrl().read().slew_rate())
    }

    /// Get the Alternate Slew Rate setting of this port. Higher values represent faster slewrates.
    pub fn slew_rate_alt(&self) -> DriveSlewRate {
        DriveSlewRate::from_u8_unchecked(self.regs().ctrl().read().slew_rate_alt())
    }

    /// Set the Slew Rate setting of this port (not in Alternate Mode). Higher values represent faster slewrates.
    pub fn set_slew_rate(&mut self, slew_rate: DriveSlewRate) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_slew_rate(slew_rate.into()));
    }

    /// Set the Alternate Slew Rate setting of this port. Higher values represent faster slewrates.
    pub fn set_slew_rate_alt(&mut self, slew_rate: DriveSlewRate) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_slew_rate_alt(slew_rate.into()));
    }

    /// Get the Data In Disable setting of this port (not in Alternate Mode)
    pub fn din_dis(&self) -> bool {
        self.regs().ctrl().read().din_dis()
    }

    /// Get the Alternate Data In Disable setting of this port
    pub fn din_dis_alt(&self) -> bool {
        self.regs().ctrl().read().din_dis_alt()
    }

    /// Set the Alternate Data In Disable setting of this port
    pub fn set_din_dis_alt(&mut self, din_dis: DataInCtrl) {
        self.regs()
            .ctrl()
            .modify(|w| w.set_din_dis_alt(matches!(din_dis, DataInCtrl::Disabled)));
    }
}

#[cfg(feature = "use_debug_pins_as_gpio")]
impl Port<'_, 'F'> {
    /// Set the Data In Disable setting of this port (not in Alternate Mode)
    ///
    /// Disabling Data In fails with [`Error::DebugPinsEnabled`] while the debug pins are still
    /// enabled, since it would cut off the debugger.
    ///
    /// The reference manual doesn't say so, but `DINDIS` also disables the input of the pins in their debug function:
    /// on hardware, setting it while a debugger is attached cuts off the SWD connection immediately (the debugger gets
    /// no response), until the next reset (`DINDIS` is cleared by reset). The Alternate Data In Disable setting
    /// ([`Self::set_din_dis_alt`]) doesn't affect the debug pins, which is why it has no such check.
    pub fn set_din_dis(&mut self, din_dis: DataInCtrl) -> Result<(), Error> {
        if matches!(din_dis, DataInCtrl::Disabled) && debug_pins_enabled() {
            return Err(Error::DebugPinsEnabled);
        }
        self.set_din_dis_unchecked(din_dis);
        Ok(())
    }
}

/// `set_din_dis` for the ports which don't hold the debug pins
macro_rules! impl_set_din_dis {
    ('F') => {};
    ($p:tt) => {
        impl Port<'_, $p> {
            /// Set the Data In Disable setting of this port (not in Alternate Mode)
            pub fn set_din_dis(&mut self, din_dis: DataInCtrl) {
                self.set_din_dis_unchecked(din_dis);
            }
        }
    };
}

/// Define the ports of the chip: field of [`Gpio`], variant of [`PortId`], letter, and number
macro_rules! define_ports {
    ($($field:ident: $port:ident $letter:tt = $number:literal,)+) => {
        /// Port-wide GPIO settings
        ///
        /// See the [Ports](crate::gpio#ports) section.
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct Gpio<'d> {
            $(
                #[doc = concat!("Port ", stringify!($port), " settings")]
                pub $field: Port<'d, $letter>,
            )+
        }

        impl<'d> Gpio<'d> {
            /// Take the port-wide settings of all GPIO ports
            pub fn new(peri: Peri<'d, peripherals::Gpio>) -> Self {
                Self {
                    $($field: Port::new(&peri),)+
                }
            }
        }

        /// Type safe representation of a Port ID
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u8)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub enum PortId {
            $(
                #[doc = concat!("Port ", stringify!($port), " id")]
                $port = $number,
            )+
        }

        impl PortId {
            pub(crate) const fn from_u8_unchecked(u: u8) -> Self {
                match u {
                    $($number => Self::$port,)+
                    _ => ::core::unreachable!(),
                }
            }

            pub(crate) const fn from_char_unchecked(c: char) -> Self {
                match c {
                    $($letter => Self::$port,)+
                    _ => ::core::unreachable!(),
                }
            }
        }

        impl TryFrom<u8> for PortId {
            type Error = Error;

            fn try_from(value: u8) -> Result<Self, Self::Error> {
                match value {
                    $($number => Ok(PortId::$port),)+
                    _ => Err(Error::InvalidPortId(value)),
                }
            }
        }

        impl TryFrom<char> for PortId {
            type Error = Error;

            fn try_from(value: char) -> Result<Self, Self::Error> {
                match value {
                    $($letter => Ok(PortId::$port),)+
                    _ => Err(Error::InvalidPortIdLabel(value)),
                }
            }
        }

        impl From<PortId> for char {
            fn from(value: PortId) -> Self {
                match value {
                    $(PortId::$port => $letter,)+
                }
            }
        }

        $(
            impl Sealed for Port<'_, $letter> {}
            impl_set_din_dis!($letter);
        )+
    };
}
crate::chip::gpio_ports!(define_ports);

/// Data In Control variants for `DIN_DIS` (and `ALT`) field in `GPIO_Px_CTRL` Port Control Register
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DataInCtrl {
    /// Data In is NOT disabled
    Enabled,
    /// Data In is disabled
    Disabled,
}

/// Drive current variants for `DRIVESTRENGTH` (and `ALT`) field in `GPIO_Px_CTRL` Port Control Register
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DriveStrength {
    /// Drive strength 10mA drive current
    Strong,
    /// Drive strength 1mA drive current
    Weak,
}

/// Slewrate limit for port pins. Higher values represent faster slewrates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DriveSlewRate {
    /// Slew rate 0
    SlewRate0,
    /// Slew rate 1
    SlewRate1,
    /// Slew rate 2
    SlewRate2,
    /// Slew rate 3
    SlewRate3,
    /// Slew rate 4
    SlewRate4,
    /// Slew rate 5
    SlewRate5,
    /// Slew rate 6
    SlewRate6,
    /// Slew rate 7
    SlewRate7,
}

impl DriveSlewRate {
    pub(crate) const fn from_u8_unchecked(u: u8) -> Self {
        match u & 0b111 {
            0 => DriveSlewRate::SlewRate0,
            1 => DriveSlewRate::SlewRate1,
            2 => DriveSlewRate::SlewRate2,
            3 => DriveSlewRate::SlewRate3,
            4 => DriveSlewRate::SlewRate4,
            5 => DriveSlewRate::SlewRate5,
            6 => DriveSlewRate::SlewRate6,
            7 => DriveSlewRate::SlewRate7,
            _ => ::core::unreachable!(),
        }
    }
}

impl From<DriveSlewRate> for u8 {
    fn from(slew_rate: DriveSlewRate) -> Self {
        match slew_rate {
            DriveSlewRate::SlewRate0 => 0,
            DriveSlewRate::SlewRate1 => 1,
            DriveSlewRate::SlewRate2 => 2,
            DriveSlewRate::SlewRate3 => 3,
            DriveSlewRate::SlewRate4 => 4,
            DriveSlewRate::SlewRate5 => 5,
            DriveSlewRate::SlewRate6 => 6,
            DriveSlewRate::SlewRate7 => 7,
        }
    }
}

impl TryFrom<u8> for DriveSlewRate {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(DriveSlewRate::SlewRate0),
            1 => Ok(DriveSlewRate::SlewRate1),
            2 => Ok(DriveSlewRate::SlewRate2),
            3 => Ok(DriveSlewRate::SlewRate3),
            4 => Ok(DriveSlewRate::SlewRate4),
            5 => Ok(DriveSlewRate::SlewRate5),
            6 => Ok(DriveSlewRate::SlewRate6),
            7 => Ok(DriveSlewRate::SlewRate7),
            x => Err(Error::InvalidSlewRate(x)),
        }
    }
}
