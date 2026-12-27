//! Peripheral Reflex System

use crate::{
    cmu,
    gpio::exti,
    pac::{
        CMU,
        prs::{
            regs::{ChCtrl, Ctrl, Routepen, Swlevel, Swpulse},
            vals::{self, ChCtrlSourcesel},
        },
    },
    peripherals, rtcc, timer,
    timer_le::{self},
};
use embassy_hal_internal::Peri;

trait SealedInstance {
    fn regs(&self) -> crate::pac::prs::Prs;
}

/// A PRS peripheral instance usable by the HAL Prs driver.
#[allow(private_bounds)]
pub trait Instance: SealedInstance + embassy_hal_internal::PeripheralType + 'static {}

impl SealedInstance for peripherals::Prs {
    fn regs(&self) -> crate::pac::prs::Prs {
        crate::pac::PRS
    }
}
impl Instance for peripherals::Prs {}

/// Peripheral Reflex System driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Prs<'d, T: Instance> {
    peri: Peri<'d, T>,
}

impl<'d, T: Instance> Prs<'d, T> {
    /// New Peripheral Reflex System driver
    pub fn new(peri: Peri<'d, T>) -> Self {
        let instance = Self { peri };
        let p = instance.peri.regs();

        // Enable clock
        CMU.hfbusclken0().modify(|w| w.set_prs(true));

        // All registers have been verified to have a `0` reset value, so using the PAC default is fine in this case
        p.swpulse().write_value(Swpulse::default());
        p.swlevel().write_value(Swlevel::default());
        p.routepen().write_value(Routepen::default());
        p.ctrl().write_value(Ctrl::default());
        for i in 0..ChannelId::COUNT {
            p.ch_ctrl(i).write_value(ChCtrl::default());
        }

        instance
    }

    /// Split the peripheral into channels
    pub fn split(self) -> Channels {
        Channels::new()
    }
}

/// Define the PRS channels of the chip: field of [`Channels`], variant of [`ChannelId`], and number
macro_rules! define_channels {
    ($($field:ident: $id:ident = $number:literal,)+) => {
        /// Container for all [`crate::prs::Channel`]s
        pub struct Channels {
            $(
                #[doc = concat!("PRS Channel ", $number)]
                pub $field: Channel<$number>,
            )+
        }

        impl Channels {
            fn new() -> Self {
                Self {
                    $($field: Channel::new(),)+
                }
            }
        }

        /// PRS channel ID
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        #[repr(u8)]
        pub enum ChannelId {
            #[default]
            $(
                #[doc = concat!("Channel ", $number)]
                $id = $number,
            )+
        }

        impl ChannelId {
            /// Number of PRS channels
            const COUNT: usize = [$($number),+].len();

            const fn from_u8_unchecked(n: u8) -> Self {
                match n {
                    $($number => Self::$id,)+
                    _ => ::core::unreachable!(),
                }
            }
        }
    };
}
crate::chip::prs_channels!(define_channels);

/// PRS Channel
pub struct Channel<const CN: u8> {
    _private: (),
}

impl<const CN: u8> Channel<CN> {
    fn new() -> Self {
        let mut instance = Self { _private: () };

        instance.set_source(ChSource::default());

        instance
    }

    /// Get the PRS channel ID
    pub fn id(&self) -> ChannelId {
        ChannelId::from_u8_unchecked(CN)
    }

    /// Select edge detection
    pub fn set_edge(&mut self, edge: Edge) {
        let r = Self::peri().ch_ctrl(CN as usize);
        r.modify(|w| w.set_edsel(edge.to_pac()));
    }

    /// Set the channel source (producer)
    pub fn set_source(&mut self, source: ChSource) {
        let (source, signal) = source.to_pac();
        Self::peri().ch_ctrl(CN as usize).modify(|w| {
            w.set_sourcesel(source);
            w.set_sigsel(signal);
        });
    }

    fn peri() -> crate::pac::prs::Prs {
        crate::pac::PRS
    }
}

/// Edge detection of a PRS channel, which replaces the signal with pulses of one `HFCLK` cycle
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Edge {
    /// No edge detection: the signal is used as it is
    #[default]
    None,
    /// A pulse for each rising edge
    Rising,
    /// A pulse for each falling edge
    Falling,
    /// A pulse for each edge
    Both,
}

impl Edge {
    const fn to_pac(self) -> vals::ChCtrlEdsel {
        match self {
            Self::None => vals::ChCtrlEdsel::Off,
            Self::Rising => vals::ChCtrlEdsel::Posedge,
            Self::Falling => vals::ChCtrlEdsel::Negedge,
            Self::Both => vals::ChCtrlEdsel::Bothedges,
        }
    }
}

/// Number of signals which a source can have
const SIGNALS: u8 = 8;

/// Signal of a source
trait Signal: Copy {
    /// Value of `SIGSEL`
    fn to_pac(self) -> u8;
}

/// Define the sources of the chip, named after their value of `SOURCESEL`, some of which have more than one signal
macro_rules! define_sources {
    ($($(#[$doc:meta])* $name:ident $(($signal:ident: $signal_type:ty))?,)+) => {
        /// PRS sources (producers)
        #[derive(Debug, Default, Clone, Copy)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub enum ChSource {
            /// No source selected
            #[default]
            None,
            /// Peripheral Reflex System
            Prs(ChannelId),
            /// General purpose Input/Output
            ///
            /// Note that GPIO producers are selected in the GPIO module using the edge interrupt configuration settings
            /// described in 26.3.5.1 Edge Interrupt Generation.
            ///
            /// GPIOPIN0 uses the selection for the EXTI0 interrupt, GPIOPIN1 uses the selection for the EXTI1
            /// interrupt, etc.
            Gpio(exti::Id),
            $(
                $(#[$doc])*
                $name $(($signal_type))?,
            )+
        }

        impl ChSource {
            /// Values of `SOURCESEL` and `SIGSEL`
            fn to_pac(self) -> (ChCtrlSourcesel, u8) {
                match self {
                    Self::None => (ChCtrlSourcesel::None, 0),
                    // Source 1 is for the channels 0 to 7, source 2 for the channels 8 to 15, etc. Their names in the
                    // PAC depend on the chip
                    Self::Prs(id) => (
                        ChCtrlSourcesel::from_bits(1 + id as u8 / SIGNALS),
                        id as u8 % SIGNALS,
                    ),
                    Self::Gpio(id) => (
                        match (id as u8) < SIGNALS {
                            true => ChCtrlSourcesel::Gpiol,
                            false => ChCtrlSourcesel::Gpioh,
                        },
                        id as u8 % SIGNALS,
                    ),
                    $(Self::$name $(($signal))? => (ChCtrlSourcesel::$name, 0 $(+ $signal.to_pac())?),)+
                }
            }
        }
    };
}
crate::chip::prs_sources!(define_sources);

/// ADC signals
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum AdcSignal {
    /// ADC single conversion done
    #[default]
    Single = 0,
    /// ADC scan conversion done
    Scan,
}

/// Signals of the USARTs which have IrDA
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum UsartIrdaSignal {
    /// USART IRDA out
    #[default]
    IrTx = 0b000,
    /// USART TX complete
    TxComplete = 0b001,
    /// USART RX Data Valid
    RxDataValid = 0b010,
    /// USART RTS
    Rts = 0b011,
    /// USART TX
    Tx = 0b101,
    /// USART CS
    Cs = 0b110,
}

/// Signals of the USARTs which don't have IrDA
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum UsartSignal {
    /// USART TX complete
    #[default]
    TxComplete = 0b001,
    /// USART RX Data Valid
    RxDataValid = 0b010,
    /// USART RTS
    Rts = 0b011,
    /// USART TX
    Tx = 0b101,
    /// USART CS
    Cs = 0b110,
}

/// Timer signals
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum TimerSignal {
    /// Timer Underflow
    #[default]
    Underflow = 0,
    /// Timer Overflow
    Overflow,
    /// Timer Capture/Compare
    Cc(timer::ChannelId),
}

/// Pcnt signals
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum PcntSignal {
    /// Triggered compare match
    #[default]
    Compare = 0,
    /// Counter overflow or underflow
    CounterOfUf,
    /// Counter direction
    CounterDir,
}

/// Implement [`Signal`] for enums whose values are the ones of `SIGSEL`
macro_rules! impl_signal {
    ($($signal:ty),+ $(,)?) => {
        $(
            impl Signal for $signal {
                fn to_pac(self) -> u8 {
                    self as u8
                }
            }
        )+
    };
}
impl_signal!(
    AdcSignal,
    UsartIrdaSignal,
    UsartSignal,
    PcntSignal,
    timer_le::ChannelId,
    cmu::ClkOutId,
);

impl Signal for TimerSignal {
    fn to_pac(self) -> u8 {
        match self {
            Self::Underflow => 0,
            Self::Overflow => 1,
            Self::Cc(id) => id as u8 + 2,
        }
    }
}

impl Signal for rtcc::ChannelId {
    fn to_pac(self) -> u8 {
        self as u8 + 1
    }
}
