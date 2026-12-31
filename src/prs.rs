//! Peripheral Reflex System

use crate::{
    Registers,
    cmu::{self, PeripheralClock},
    gpio::exti,
    pac::prs::{
        regs::{ChCtrl, Ctrl, Routepen, Swlevel, Swpulse},
        vals::{self, ChCtrlSourcesel},
    },
    peripherals, rtcc,
    timer_le::{self},
};
use embassy_hal_internal::Peri;

crate::impl_registers!(Prs: crate::pac::prs::Prs = PRS);

/// Peripheral Reflex System driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Prs<'d> {
    peri: Peri<'d, peripherals::Prs>,
}

impl<'d> Prs<'d> {
    /// New Peripheral Reflex System driver
    pub fn new(peri: Peri<'d, peripherals::Prs>) -> Self {
        let instance = Self { peri };
        let p = instance.peri.regs();

        // Enable clock
        PeripheralClock::Prs.enable();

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
    pub fn split(self) -> Channels<'d> {
        Channels::new(&self.peri)
    }
}

/// Define the PRS channels of the chip: field of [`Channels`], variant of [`ChannelId`], and number
macro_rules! define_channels {
    ($($field:ident: $id:ident = $number:literal,)+) => {
        /// Container for all [`crate::prs::Channel`]s
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct Channels<'d> {
            $(
                #[doc = concat!("PRS Channel ", $number)]
                pub $field: Channel<'d, $number>,
            )+
        }

        impl<'d> Channels<'d> {
            fn new(peri: &Peri<'d, peripherals::Prs>) -> Self {
                Self {
                    $($field: Channel::new(peri),)+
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

            /// Only for constants: a number without a channel fails the build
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
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channel<'d, const CN: u8> {
    peri: Peri<'d, peripherals::Prs>,
}

impl<'d, const CN: u8> Channel<'d, CN> {
    fn new(peri: &Peri<'d, peripherals::Prs>) -> Self {
        let mut instance = Self {
            // SAFETY: each channel only uses its own register
            peri: unsafe { peri.clone_unchecked() },
        };

        instance.set_source(ChSource::default());

        instance
    }

    /// Channel id, evaluated at compile time (an invalid `CN` fails the build)
    const ID: ChannelId = ChannelId::from_u8_unchecked(CN);

    /// Get the PRS channel ID
    pub fn id(&self) -> ChannelId {
        Self::ID
    }

    /// Select edge detection
    pub fn set_edge(&mut self, edge: Edge) {
        self.peri
            .regs()
            .ch_ctrl(CN as usize)
            .modify(|w| w.set_edsel(edge.to_pac()));
    }

    /// Set the channel source (producer)
    pub fn set_source(&mut self, source: ChSource) {
        let (source, signal) = source.to_pac();
        self.peri.regs().ch_ctrl(CN as usize).modify(|w| {
            w.set_sourcesel(source);
            w.set_sigsel(signal);
        });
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
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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

/// Signals of the timers which have three Capture/Compare channels ([`crate::timer::Channels3`])
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum TimerSignal {
    /// Timer Underflow
    #[default]
    Underflow = 0,
    /// Timer Overflow
    Overflow,
    /// Timer Capture/Compare channel 0
    Cc0,
    /// Timer Capture/Compare channel 1
    Cc1,
    /// Timer Capture/Compare channel 2
    Cc2,
}

/// Signals of the timers which have four Capture/Compare channels ([`crate::timer::Channels4`])
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum TimerSignal4 {
    /// Timer Underflow
    #[default]
    Underflow = 0,
    /// Timer Overflow
    Overflow,
    /// Timer Capture/Compare channel 0
    Cc0,
    /// Timer Capture/Compare channel 1
    Cc1,
    /// Timer Capture/Compare channel 2
    Cc2,
    /// Timer Capture/Compare channel 3
    Cc3,
}

/// Pcnt signals
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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
    TimerSignal,
    TimerSignal4,
    timer_le::ChannelId,
    cmu::ClkOutId,
);

impl Signal for rtcc::ChannelId {
    fn to_pac(self) -> u8 {
        self as u8 + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `SIGSEL` of a source
    fn signal(source: ChSource) -> u8 {
        source.to_pac().1
    }

    /// The values of the reference manuals (EFM32PG1: 13.5.11), which are the same for all the chips
    #[test]
    fn signals() {
        assert_eq!(signal(ChSource::Timer0(TimerSignal::Underflow)), 0);
        assert_eq!(signal(ChSource::Timer0(TimerSignal::Overflow)), 1);
        assert_eq!(signal(ChSource::Timer0(TimerSignal::Cc0)), 2);
        assert_eq!(signal(ChSource::Timer0(TimerSignal::Cc2)), 4);
        // Only `TIMER1` and `WTIMER1` have a fourth channel
        assert_eq!(signal(ChSource::Timer1(TimerSignal4::Overflow)), 1);
        assert_eq!(signal(ChSource::Timer1(TimerSignal4::Cc2)), 4);
        assert_eq!(signal(ChSource::Timer1(TimerSignal4::Cc3)), 5);

        assert_eq!(signal(ChSource::Rtcc(rtcc::ChannelId::Ch0)), 1);
        assert_eq!(signal(ChSource::Rtcc(rtcc::ChannelId::Ch2)), 3);
        assert_eq!(signal(ChSource::Adc0(AdcSignal::Scan)), 1);
        assert_eq!(signal(ChSource::Pcnt0(PcntSignal::CounterDir)), 2);
        assert_eq!(signal(ChSource::Acmp0), 0);
    }

    /// The channels and the pins have one source for each 8 of them
    #[test]
    fn channels_and_pins() {
        let (source, signal) = ChSource::Prs(ChannelId::Ch7).to_pac();
        assert_eq!((source.to_bits(), signal), (1, 7));
        let (source, signal) = ChSource::Prs(ChannelId::Ch8).to_pac();
        assert_eq!((source.to_bits(), signal), (2, 0));

        let (source, signal) = ChSource::Gpio(exti::Id::Exti7).to_pac();
        assert!(source == ChCtrlSourcesel::Gpiol && signal == 7);
        let (source, signal) = ChSource::Gpio(exti::Id::Exti8).to_pac();
        assert!(source == ChCtrlSourcesel::Gpioh && signal == 0);
    }
}
