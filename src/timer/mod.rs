//! Timer/Counter
//!
//! Each driver takes the whole timer:
//!
//! | Driver           | Use                                                                         |
//! |------------------|-----------------------------------------------------------------------------|
//! | [`Timer`]        | Counting time or events, with interrupts, and channels for capture/compare  |
//! | [`pwm::Pwm`]     | PWM outputs, one per channel, which implement `SetDutyCycle`                |
//! | [`delay::Delay`] | Blocking delays, which implement `DelayNs`                                  |

pub mod delay;
#[cfg(feature = "_efemb")]
pub mod efemb;
pub mod pwm;

use crate::{
    SingleCycleRMW,
    fmt::Format,
    gpio::{Input, Pin, Pull},
    interrupt::{self, typelevel::Interrupt as _},
    pac::timer::{regs::Ifs, vals},
    peripherals, prs,
};
use core::marker::PhantomData;
use embassy_hal_internal::Peri;

/// Timer peripheral ID
#[derive(Clone, Copy)]
#[repr(u8)]
enum TimerId {
    /// Timer0 peripheral
    Timer0,
    /// Timer1 peripheral
    Timer1,
}

impl TimerId {
    /// Number of Timer peripherals
    #[cfg(feature = "_efemb")]
    const COUNT: usize = 2;
}

trait SealedInstance: embassy_hal_internal::PeripheralType + 'static {
    /// PAC register block of this timer instance
    const REGS: crate::pac::timer::Timer;
    /// Timer peripheral ID
    const ID: TimerId;

    fn regs(&self) -> crate::pac::timer::Timer {
        Self::REGS
    }

    fn id(&self) -> TimerId {
        Self::ID
    }
}

/// A timer peripheral instance usable by the HAL timer driver.
#[allow(private_bounds)]
pub trait TimerInstance: SealedInstance {
    /// Interrupt of this timer instance
    type Interrupt: interrupt::typelevel::Interrupt;
    /// Capture/Compare channels of this timer instance: [`Channels3`] or [`Channels4`]
    #[allow(private_bounds)]
    type Channels<'d>: SealedChannels<'d, Self> + Format;
    /// PWM channels of this timer instance: [`pwm::Channels3`] or [`pwm::Channels4`]
    #[allow(private_bounds)]
    type PwmChannels<'d>: SealedChannels<'d, Self> + Format;
}

impl SealedInstance for peripherals::Timer0 {
    const REGS: crate::pac::timer::Timer = crate::pac::TIMER0;
    const ID: TimerId = TimerId::Timer0;
}
impl TimerInstance for peripherals::Timer0 {
    type Interrupt = interrupt::typelevel::TIMER0;
    type Channels<'d> = Channels3<'d, Self>;
    type PwmChannels<'d> = pwm::Channels3<'d, Self>;
}

impl SealedInstance for peripherals::Timer1 {
    const REGS: crate::pac::timer::Timer = crate::pac::TIMER1;
    const ID: TimerId = TimerId::Timer1;
}
impl TimerInstance for peripherals::Timer1 {
    type Interrupt = interrupt::typelevel::TIMER1;
    type Channels<'d> = Channels4<'d, Self>;
    type PwmChannels<'d> = pwm::Channels4<'d, Self>;
}

/// Enable the clock of the timer, and stop it, with the reset values in the registers which don't belong to a channel:
/// it counts all the 16 bits up, without a prescaler
///
/// The interrupt is disabled in the NVIC.
fn reset<T: TimerInstance>(peri: &Peri<'_, T>) {
    let p = peri.regs();

    T::Interrupt::disable();
    crate::pac::CMU
        .hfperclken0()
        .modify(|w| w.set_timer(peri.id() as usize, true));

    p.cmd().write(|w| w.set_stop(true));
    p.ien().write_value(Default::default());
    p.ifc().write_value(Ifs(Interrupts::ALL.into()));
    p.routepen().write_value(Default::default());
    p.ctrl().write_value(Default::default());
    p.cnt().write_value(Default::default());
    // Its default value in the PAC is 0, unlike its reset value
    p.top().write(|w| w.set_top(u16::MAX));
}

/// Rounded division, between the clock of a timer, its frequency and its period. `None` if the `divisor` is 0.
pub(crate) fn div_round(clock: u32, divisor: u64) -> Option<u64> {
    (u64::from(clock) + divisor / 2).checked_div(divisor)
}

/// Compare value with the same duty cycle for another period, both in ticks
pub(crate) fn scale_duty(duty: u16, old_period: u16, new_period: u16) -> u16 {
    // The duty cycle is at most 100 %, so that the result fits
    let duty = u32::from(duty.min(old_period)) * u32::from(new_period);
    div_round(duty, old_period.into()).unwrap_or(0) as u16
}

/// The frequency can't be reached: it's 0, more than half the frequency of the timer's clock, or too low for this
/// clock. If the clock is off, no frequency can be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FrequencyError;

/// Timer interrupt handler, to be bound to the timer's interrupt (`TIMER0` or `TIMER1`) with
/// [`crate::bind_interrupts!`]
///
/// It clears the raised flags of the enabled interrupts, and passes them to the task awaiting `Timer::interrupt`
/// (with one of the `efemb-timdrv-*` features).
/// The flags of the disabled interrupts are left untouched, so that they can be polled.
pub struct InterruptHandler<T: TimerInstance> {
    _phantom: PhantomData<T>,
}

impl<T: TimerInstance> interrupt::typelevel::Handler<T::Interrupt> for InterruptHandler<T> {
    unsafe fn on_interrupt() {
        let regs = T::REGS;
        let flags = Interrupts::new_unchecked(regs.if_().read().0 & regs.ien().read().0);

        // clear interrupt flags
        regs.ifc().write_value(Ifs(flags.into()));

        #[cfg(feature = "_efemb")]
        efemb::on_interrupt(T::ID, flags);
        #[cfg(not(feature = "_efemb"))]
        let _ = flags;
    }
}

/// Timer, which counts time or events
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Timer<'d, T: TimerInstance> {
    peri: Peri<'d, T>,
    /// Timer Capture/Compare channels
    pub channels: T::Channels<'d>,
}

impl<'d, T: TimerInstance> Timer<'d, T> {
    /// New Timer driver
    ///
    /// The timer's interrupt must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], and is enabled in
    /// the NVIC. The Capture/Compare channels are off, until they are configured with [`Channel::set_config`].
    pub fn new(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        config: &Config,
    ) -> Self {
        reset(&peri);
        let mut instance = Self {
            channels: T::Channels::new(&peri),
            peri,
        };

        let p = instance.peri.regs();
        p.ctrl().write(|w| {
            w.set_mode(config.mode.to_pac());
            w.set_sync(config.synchronized);
            w.set_osmen(config.one_shot);
            w.set_clksel(config.clock.to_pac());
            w.set_presc(config.prescaler.to_pac());
        });
        p.cnt().write(|w| w.set_cnt(config.count));
        p.top().write(|w| w.set_top(config.top));

        instance.enable_interrupts(config.interrupts);
        T::Interrupt::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding`)
        unsafe { T::Interrupt::enable() };

        instance
    }

    /// Start Timer
    pub fn start(&mut self) {
        self.peri.regs().cmd().write(|w| w.set_start(true));
    }

    /// Stop Timer
    pub fn stop(&mut self) {
        self.peri.regs().cmd().write(|w| w.set_stop(true));
    }

    /// Get Timer count value
    pub fn count(&mut self) -> u16 {
        self.peri.regs().cnt().read().cnt()
    }

    /// Set Timer count value
    pub fn set_count(&mut self, count: u16) {
        self.peri.regs().cnt().write(|w| w.set_cnt(count));
    }

    /// Wait for timer flag by polling the peripheral interrupt flag
    ///
    /// Timer must be running before calling this function,
    pub fn poll_for_interrupt(&mut self, flag: Interrupt) {
        self.clear_interrupt(flag);
        while !self.get_interrupt(flag) {
            cortex_m::asm::nop();
        }
        self.clear_interrupt(flag);
    }

    /// Enable single interrupt
    pub fn enable_interrupt(&mut self, flag: Interrupt) {
        self.peri.regs().ien().sc_set(1u32 << flag as u8);
    }

    /// Set single interrupt flag
    pub fn get_interrupt(&self, flag: Interrupt) -> bool {
        (self.peri.regs().if_().read().0 & (1u32 << flag as u8)) != 0
    }

    /// Set single interrupt flag
    pub fn set_interrupt(&mut self, flag: Interrupt) {
        self.peri.regs().ifs().write_value(Ifs(1u32 << flag as u8));
    }

    /// Clear single interrupt flag
    pub fn clear_interrupt(&mut self, flag: Interrupt) {
        self.peri.regs().ifc().write_value(Ifs(1u32 << flag as u8));
    }

    /// Enable multiple interrupts
    pub fn enable_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ien().sc_set(flags.into());
    }

    /// Disable multiple interrupts
    pub fn disable_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ien().sc_clear(flags.into());
    }

    /// Get all interrupt flags
    pub fn get_interrupts(&mut self) -> Interrupts {
        Interrupts::new_unchecked(self.peri.regs().if_().read().0)
    }

    /// Set multiple interrupt flags
    pub fn set_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ifs().write_value(Ifs(flags.into()));
    }

    /// Clear multiple interrupt flags
    pub fn clear_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ifc().write_value(Ifs(flags.into()));
    }

    /// Async await for timer interrupt
    #[cfg(feature = "_efemb")]
    pub async fn interrupt(&self) -> Interrupts {
        efemb::InterruptsFuture::new(unsafe { self.peri.clone_unchecked() }).await
    }
}

/// Timer interrupt flags
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Interrupt {
    /// Overflow Interrupt Flag
    #[default]
    Overflow = 0,
    /// Underflow Interrupt Flag
    Underflow,
    /// Direction Change Detect Interrupt Flag.
    ///
    /// Set only in Quadrature Decoder mode
    DirChange,
    /// CC Channel 0 Interrupt Flag
    Cc0 = 4,
    /// CC Channel 1 Interrupt Flag
    Cc1,
    /// CC Channel 2 Interrupt Flag
    Cc2,
    /// CC Channel 3 Interrupt Flag
    Cc3,
    /// CC Channel 0 Input Capture Buffer Overflow Interrupt Flag.
    ///
    /// A new capture value has pushed an unread value out of TIMERn_CC0_CCVB
    Cc0InputCaptureBufOvf,
    /// CC Channel 1 Input Capture Buffer Overflow Interrupt Flag.
    ///
    /// A new capture value has pushed an unread value out of TIMERn_CC1_CCVB
    Cc1InputCaptureBufOvf,
    /// CC Channel 2 Input Capture Buffer Overflow Interrupt Flag.
    ///
    /// A new capture value has pushed an unread value out of TIMERn_CC2_CCVB
    Cc2InputCaptureBufOvf,
    /// CC Channel 3 Input Capture Buffer Overflow Interrupt Flag.
    ///
    /// A new capture value has pushed an unread value out of TIMERn_CC3_CCVB
    Cc3InputCaptureBufOvf,
}

/// Interrupt flags bitfield
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct Interrupts(u32);

impl Interrupts {
    /// All interrupt flags
    pub const ALL: Self = Self::new(Interrupt::Overflow)
        .with_flag(Interrupt::Underflow)
        .with_flag(Interrupt::DirChange)
        .with_flag(Interrupt::Cc0)
        .with_flag(Interrupt::Cc1)
        .with_flag(Interrupt::Cc2)
        .with_flag(Interrupt::Cc3)
        .with_flag(Interrupt::Cc0InputCaptureBufOvf)
        .with_flag(Interrupt::Cc1InputCaptureBufOvf)
        .with_flag(Interrupt::Cc2InputCaptureBufOvf)
        .with_flag(Interrupt::Cc3InputCaptureBufOvf);

    /// Create interrupts bitfield starting from given flag
    pub const fn new(flag: Interrupt) -> Self {
        Self(1u32 << flag as u8)
    }

    /// Bitfield builder with given interrupt flag
    pub const fn with_flag(self, flag: Interrupt) -> Self {
        Self(self.0 | (1u32 << flag as u8))
    }

    /// Get state of given flag
    pub const fn is_set(&self, flag: Interrupt) -> bool {
        (self.0 & (1u32 << flag as u8)) != 0
    }

    /// Create a new bitfield from unchecked `u32` raw bitfield.
    ///
    /// This is meant to be used to convert the values of the IF* registers into [`Interrupts`]
    fn new_unchecked(raw_flags: u32) -> Self {
        Self(raw_flags)
    }
}

impl From<Interrupts> for u32 {
    fn from(value: Interrupts) -> Self {
        value.0
    }
}

/// Timer channel
///
/// Dropping it disconnects its input pin.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channel<'d, T: TimerInstance, const CN: u8> {
    peri: Peri<'d, T>,
    input_pin: Option<Input<'d>>,
}

impl<'d, T: TimerInstance, const CN: u8> Channel<'d, T, CN> {
    /// The channel is turned off. The clock of the timer must be enabled.
    fn new(parent_peri: &Peri<'d, T>) -> Self {
        let mut channel = Self {
            peri: unsafe { parent_peri.clone_unchecked() },
            input_pin: None,
        };
        channel.set_config(&ChannelConfig::default());
        channel
    }

    /// Set channel config
    pub fn set_config(&mut self, config: &ChannelConfig) {
        self.regs().ctrl().write(|w| {
            w.set_mode(config.mode.to_pac());
            w.set_icedge(config.capture_edge.to_pac());
            w.set_icevctrl(config.capture_event.to_pac());
            if let ChannelInput::Prs(channel) = config.input {
                w.set_insel(true);
                w.set_prssel(vals::CcCtrlPrsSel::from_bits(channel as u8));
            }
        });
    }

    /// Use `pin` as the input of the channel, if [`ChannelConfig::input`] is [`ChannelInput::Pin`]
    ///
    /// The pin is configured as an input. It replaces the previous one, which is disconnected.
    pub fn set_input_pin(&mut self, pin: Peri<'d, impl TimerPin<T, CN>>, pull: Pull) {
        let p = self.peri.regs();
        let loc = vals::CcLoc::from_bits(pin.loc());
        self.input_pin = Some(Input::new(pin, pull));
        // These registers are shared with the other channels. The EFM32PG1B also captures from pins which aren't
        // enabled in `ROUTEPEN`, but the field is documented as needed for inputs (RM 18.5.12).
        critical_section::with(|_| {
            p.routeloc0().modify(|w| w.set_cc_loc(CN as usize, loc));
            p.routepen().modify(|w| w.set_cc_pen(CN as usize, true));
        });
    }

    /// Get the oldest captured value which wasn't read yet, in the mode [`ChannelMode::Capture`]
    pub fn capture(&mut self) -> u16 {
        self.regs().ccv().read().ccv()
    }

    /// Get the compare value (`CCV`)
    pub fn compare(&self) -> u16 {
        self.regs().ccv().read().ccv()
    }

    /// Set the compare value (`CCV`)
    pub fn set_compare(&mut self, value: u16) {
        self.regs().ccv().write(|w| w.set_ccv(value));
    }

    fn regs(&self) -> crate::pac::timer::Channel {
        self.peri.regs().cc(CN as usize)
    }
}

impl<'d, T: TimerInstance, const CN: u8> Drop for Channel<'d, T, CN> {
    fn drop(&mut self) {
        if self.input_pin.take().is_some() {
            let p = self.peri.regs();
            critical_section::with(|_| p.routepen().modify(|w| w.set_cc_pen(CN as usize, false)));
        }
    }
}

/// All the Capture/Compare channels of a timer
trait SealedChannels<'d, T: TimerInstance> {
    /// The channels are turned off. The clock of the timer must be enabled.
    fn new(peri: &Peri<'d, T>) -> Self;
}

/// Define the channels of the timers which have `$count` of them
macro_rules! channels {
    ($name:ident, $channel:ident, $count:literal: $($field:ident $cn:literal),+) => {
        #[doc = concat!("Channels of a timer which has ", $count, " of them")]
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name<'d, T: TimerInstance> {
            $(
                #[doc = concat!("Channel ", $cn)]
                pub $field: $channel<'d, T, $cn>,
            )+
        }

        impl<'d, T: TimerInstance> SealedChannels<'d, T> for $name<'d, T> {
            fn new(peri: &Peri<'d, T>) -> Self {
                Self {
                    $($field: $channel::new(peri)),+
                }
            }
        }
    };
}

use channels;

channels!(Channels3, Channel, 3: ch0 0, ch1 1, ch2 2);
channels!(Channels4, Channel, 4: ch0 0, ch1 1, ch2 2, ch3 3);

/// Timer driver config
///
/// The channels have their own config, see [`Channel::set_config`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Counting mode (`MODE`)
    pub mode: Mode,
    /// Timer is started/stopped/reloaded by start/stop/reload commands in the other timers
    pub synchronized: bool,
    /// One-shot counter mode enabled
    pub one_shot: bool,
    /// Clock source for the timer (`CLKSEL`)
    pub clock: ClockSource,
    /// Prescaler of the `HFPERCLK` (`PRESC`)
    pub prescaler: Prescaler,
    /// Initial counter value (`CNT`)
    pub count: u16,
    /// Top value for the counter (`TOP`)
    pub top: u16,
    /// Enabled interrupts
    pub interrupts: Interrupts,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Up,
            synchronized: false,
            one_shot: false,
            clock: ClockSource::HfPerClk,
            prescaler: Prescaler::Div1,
            count: Default::default(),
            // match the register default (makes sense since `count` defaults to `0` and `mode` to `Up`)
            top: u16::MAX,
            interrupts: Default::default(),
        }
    }
}

/// Counting mode
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Mode {
    /// Count up to the top value, then start again from 0
    #[default]
    Up,
    /// Count down to 0, then start again from the top value
    Down,
    /// Count up to the top value, then down to 0
    UpDown,
    /// Count the steps of a quadrature encoder, on the inputs of the channels 0 and 1
    Quadrature,
}

impl Mode {
    const fn to_pac(self) -> vals::CtrlMode {
        match self {
            Self::Up => vals::CtrlMode::Up,
            Self::Down => vals::CtrlMode::Down,
            Self::UpDown => vals::CtrlMode::Updown,
            Self::Quadrature => vals::CtrlMode::Qdec,
        }
    }
}

/// Clock source of a timer
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ClockSource {
    /// `HFPERCLK`, divided by the [`Prescaler`]
    #[default]
    HfPerClk,
    /// Edges on the input of channel 1
    Channel1,
    /// Overflows (or underflows, if it counts down) of the timer with the previous number
    PreviousTimer,
}

impl ClockSource {
    const fn to_pac(self) -> vals::Clksel {
        match self {
            Self::HfPerClk => vals::Clksel::Preschfperclk,
            Self::Channel1 => vals::Clksel::Cc1,
            Self::PreviousTimer => vals::Clksel::Timerouf,
        }
    }
}

/// Divider between the `HFPERCLK` and the clock of the timer
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Prescaler {
    /// Divide by 1
    #[default]
    Div1,
    /// Divide by 2
    Div2,
    /// Divide by 4
    Div4,
    /// Divide by 8
    Div8,
    /// Divide by 16
    Div16,
    /// Divide by 32
    Div32,
    /// Divide by 64
    Div64,
    /// Divide by 128
    Div128,
    /// Divide by 256
    Div256,
    /// Divide by 512
    Div512,
    /// Divide by 1024
    Div1024,
}

impl Prescaler {
    /// All the prescalers, from the smallest to the largest divider
    const ALL: [Self; 11] = [
        Self::Div1,
        Self::Div2,
        Self::Div4,
        Self::Div8,
        Self::Div16,
        Self::Div32,
        Self::Div64,
        Self::Div128,
        Self::Div256,
        Self::Div512,
        Self::Div1024,
    ];

    /// Number by which the clock is divided
    pub const fn divider(self) -> u16 {
        1 << self as u8
    }

    const fn to_pac(self) -> vals::Presc {
        vals::Presc::from_bits(self as u8)
    }
}

/// Timer Capture/Compare Channel ID
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum ChannelId {
    /// Timer Capture/Compare Channel 0
    #[default]
    Ch0,
    /// Timer Capture/Compare Channel 1
    Ch1,
    /// Timer Capture/Compare Channel 2
    Ch2,
    /// Timer Capture/Compare Channel 3
    Ch3,
}

/// Timer Compare/Capture channel config
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChannelConfig {
    /// Channel mode (`MODE`)
    pub mode: ChannelMode,
    /// Input of the channel (`INSEL`)
    pub input: ChannelInput,
    /// Edges of the input which are captured (`ICEDGE`)
    pub capture_edge: CaptureEdge,
    /// Captures which raise the interrupt flag, and send a pulse on the PRS (`ICEVCTRL`)
    pub capture_event: CaptureEvent,
}

/// Capture/Compare channel mode
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ChannelMode {
    /// Channel turned off
    #[default]
    Off,
    /// Input capture: an edge of the input stores the value of the counter
    Capture,
    /// Output compare: the counter is compared to the value of the channel
    Compare,
    /// Pulse width modulation. See [`pwm::Pwm`] for a PWM on a pin.
    Pwm,
}

impl ChannelMode {
    const fn to_pac(self) -> vals::CcCtrlMode {
        match self {
            Self::Off => vals::CcCtrlMode::Off,
            Self::Capture => vals::CcCtrlMode::Inputcapture,
            Self::Compare => vals::CcCtrlMode::Outputcompare,
            Self::Pwm => vals::CcCtrlMode::Pwm,
        }
    }
}

/// Input of a Capture/Compare channel
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ChannelInput {
    /// The pin given to [`Channel::set_input_pin`]
    #[default]
    Pin,
    /// A PRS channel
    Prs(prs::ChannelId),
}

/// Edges of the input which are captured
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CaptureEdge {
    /// Rising edges
    #[default]
    Rising,
    /// Falling edges
    Falling,
    /// Rising and falling edges
    Both,
    /// No edge detection: the signal is used as it is
    None,
}

impl CaptureEdge {
    const fn to_pac(self) -> vals::CcCtrlIcEdge {
        match self {
            Self::Rising => vals::CcCtrlIcEdge::Rising,
            Self::Falling => vals::CcCtrlIcEdge::Falling,
            Self::Both => vals::CcCtrlIcEdge::Both,
            Self::None => vals::CcCtrlIcEdge::None,
        }
    }
}

/// Captures which raise the interrupt flag, and send a pulse on the PRS
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CaptureEvent {
    /// Every capture
    #[default]
    EveryEdge,
    /// Every second capture
    EverySecondEdge,
    /// Captures of rising edges, for [`CaptureEdge::Both`]
    Rising,
    /// Captures of falling edges, for [`CaptureEdge::Both`]
    Falling,
}

impl CaptureEvent {
    const fn to_pac(self) -> vals::CcCtrlIcEvCtrl {
        match self {
            Self::EveryEdge => vals::CcCtrlIcEvCtrl::Everyedge,
            Self::EverySecondEdge => vals::CcCtrlIcEvCtrl::Everysecondedge,
            Self::Rising => vals::CcCtrlIcEvCtrl::Rising,
            Self::Falling => vals::CcCtrlIcEvCtrl::Falling,
        }
    }
}

/// Pins which can be routed to the Capture/Compare channel `CN` of the timer `T`
///
/// See the alternate functions `TIM0_CC0`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the pin of channel {CN} of `{T}`",
    label = "this pin can't be routed to the timer channel"
)]
pub trait TimerPin<T: TimerInstance, const CN: u8>: Pin {
    /// `TIMERn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Implement [`TimerPin`] for a pin, at a location of a timer channel
///
/// (timer, timer_channel, loc, pin), or without the timer if all the timers which have the channel use the same pins
macro_rules! impl_timer_channel_loc {
    // Only TIMER1 has a channel 3
    (3, $loc:literal, $pin:ident) => {
        impl_timer_channel_loc!(Timer1, 3, $loc, $pin);
    };
    ($channel:literal, $loc:literal, $pin:ident) => {
        impl_timer_channel_loc!(Timer0, $channel, $loc, $pin);
        impl_timer_channel_loc!(Timer1, $channel, $loc, $pin);
    };
    ($timer:ident, $channel:literal, $loc:literal, $pin:ident) => {
        impl TimerPin<peripherals::$timer, $channel> for peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_timer_channel_loc!(0, 0, PA0);
impl_timer_channel_loc!(0, 1, PA1);
impl_timer_channel_loc!(0, 2, PA2);
impl_timer_channel_loc!(0, 3, PA3);
impl_timer_channel_loc!(0, 4, PA4);
impl_timer_channel_loc!(0, 5, PA5);
impl_timer_channel_loc!(0, 6, PB11);
impl_timer_channel_loc!(0, 7, PB12);
impl_timer_channel_loc!(0, 8, PB13);
impl_timer_channel_loc!(0, 9, PB14);
impl_timer_channel_loc!(0, 10, PB15);
impl_timer_channel_loc!(0, 11, PC6);
impl_timer_channel_loc!(0, 12, PC7);
impl_timer_channel_loc!(0, 13, PC8);
impl_timer_channel_loc!(0, 14, PC9);
impl_timer_channel_loc!(0, 15, PC10);
impl_timer_channel_loc!(0, 16, PC11);
impl_timer_channel_loc!(0, 17, PD9);
impl_timer_channel_loc!(0, 18, PD10);
impl_timer_channel_loc!(0, 19, PD11);
impl_timer_channel_loc!(0, 20, PD12);
impl_timer_channel_loc!(0, 21, PD13);
impl_timer_channel_loc!(0, 22, PD14);
impl_timer_channel_loc!(0, 23, PD15);
impl_timer_channel_loc!(0, 24, PF0);
impl_timer_channel_loc!(0, 25, PF1);
impl_timer_channel_loc!(0, 26, PF2);
impl_timer_channel_loc!(0, 27, PF3);
impl_timer_channel_loc!(0, 28, PF4);
impl_timer_channel_loc!(0, 29, PF5);
impl_timer_channel_loc!(0, 30, PF6);
impl_timer_channel_loc!(0, 31, PF7);

impl_timer_channel_loc!(1, 0, PA1);
impl_timer_channel_loc!(1, 1, PA2);
impl_timer_channel_loc!(1, 2, PA3);
impl_timer_channel_loc!(1, 3, PA4);
impl_timer_channel_loc!(1, 4, PA5);
impl_timer_channel_loc!(1, 5, PB11);
impl_timer_channel_loc!(1, 6, PB12);
impl_timer_channel_loc!(1, 7, PB13);
impl_timer_channel_loc!(1, 8, PB14);
impl_timer_channel_loc!(1, 9, PB15);
impl_timer_channel_loc!(1, 10, PC6);
impl_timer_channel_loc!(1, 11, PC7);
impl_timer_channel_loc!(1, 12, PC8);
impl_timer_channel_loc!(1, 13, PC9);
impl_timer_channel_loc!(1, 14, PC10);
impl_timer_channel_loc!(1, 15, PC11);
impl_timer_channel_loc!(1, 16, PD9);
impl_timer_channel_loc!(1, 17, PD10);
impl_timer_channel_loc!(1, 18, PD11);
impl_timer_channel_loc!(1, 19, PD12);
impl_timer_channel_loc!(1, 20, PD13);
impl_timer_channel_loc!(1, 21, PD14);
impl_timer_channel_loc!(1, 22, PD15);
impl_timer_channel_loc!(1, 23, PF0);
impl_timer_channel_loc!(1, 24, PF1);
impl_timer_channel_loc!(1, 25, PF2);
impl_timer_channel_loc!(1, 26, PF3);
impl_timer_channel_loc!(1, 27, PF4);
impl_timer_channel_loc!(1, 28, PF5);
impl_timer_channel_loc!(1, 29, PF6);
impl_timer_channel_loc!(1, 30, PF7);
impl_timer_channel_loc!(1, 31, PA0);

impl_timer_channel_loc!(2, 0, PA2);
impl_timer_channel_loc!(2, 1, PA3);
impl_timer_channel_loc!(2, 2, PA4);
impl_timer_channel_loc!(2, 3, PA5);
impl_timer_channel_loc!(2, 4, PB11);
impl_timer_channel_loc!(2, 5, PB12);
impl_timer_channel_loc!(2, 6, PB13);
impl_timer_channel_loc!(2, 7, PB14);
impl_timer_channel_loc!(2, 8, PB15);
impl_timer_channel_loc!(2, 9, PC6);
impl_timer_channel_loc!(2, 10, PC7);
impl_timer_channel_loc!(2, 11, PC8);
impl_timer_channel_loc!(2, 12, PC9);
impl_timer_channel_loc!(2, 13, PC10);
impl_timer_channel_loc!(2, 14, PC11);
impl_timer_channel_loc!(2, 15, PD9);
impl_timer_channel_loc!(2, 16, PD10);
impl_timer_channel_loc!(2, 17, PD11);
impl_timer_channel_loc!(2, 18, PD12);
impl_timer_channel_loc!(2, 19, PD13);
impl_timer_channel_loc!(2, 20, PD14);
impl_timer_channel_loc!(2, 21, PD15);
impl_timer_channel_loc!(2, 22, PF0);
impl_timer_channel_loc!(2, 23, PF1);
impl_timer_channel_loc!(2, 24, PF2);
impl_timer_channel_loc!(2, 25, PF3);
impl_timer_channel_loc!(2, 26, PF4);
impl_timer_channel_loc!(2, 27, PF5);
impl_timer_channel_loc!(2, 28, PF6);
impl_timer_channel_loc!(2, 29, PF7);
impl_timer_channel_loc!(2, 30, PA0);
impl_timer_channel_loc!(2, 31, PA1);

impl_timer_channel_loc!(3, 0, PA3);
impl_timer_channel_loc!(3, 1, PA4);
impl_timer_channel_loc!(3, 2, PA5);
impl_timer_channel_loc!(3, 3, PB11);
impl_timer_channel_loc!(3, 4, PB12);
impl_timer_channel_loc!(3, 5, PB13);
impl_timer_channel_loc!(3, 6, PB14);
impl_timer_channel_loc!(3, 7, PB15);
impl_timer_channel_loc!(3, 8, PC6);
impl_timer_channel_loc!(3, 9, PC7);
impl_timer_channel_loc!(3, 10, PC8);
impl_timer_channel_loc!(3, 11, PC9);
impl_timer_channel_loc!(3, 12, PC10);
impl_timer_channel_loc!(3, 13, PC11);
impl_timer_channel_loc!(3, 14, PD9);
impl_timer_channel_loc!(3, 15, PD10);
impl_timer_channel_loc!(3, 16, PD11);
impl_timer_channel_loc!(3, 17, PD12);
impl_timer_channel_loc!(3, 18, PD13);
impl_timer_channel_loc!(3, 19, PD14);
impl_timer_channel_loc!(3, 20, PD15);
impl_timer_channel_loc!(3, 21, PF0);
impl_timer_channel_loc!(3, 22, PF1);
impl_timer_channel_loc!(3, 23, PF2);
impl_timer_channel_loc!(3, 24, PF3);
impl_timer_channel_loc!(3, 25, PF4);
impl_timer_channel_loc!(3, 26, PF5);
impl_timer_channel_loc!(3, 27, PF6);
impl_timer_channel_loc!(3, 28, PF7);
impl_timer_channel_loc!(3, 29, PA0);
impl_timer_channel_loc!(3, 30, PA1);
impl_timer_channel_loc!(3, 31, PA2);
