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
    Registers, SingleCycleRMW,
    cmu::PeripheralClock,
    emu::HfUser,
    fmt::Format,
    gpio::{Input, Pin, Pull},
    interrupt::{self, typelevel::Interrupt as _},
    pac::timer::{regs::Ifs, vals},
    prs,
};
use core::marker::PhantomData;
use embassy_hal_internal::Peri;

pub(crate) trait SealedInstance: Registers<Block = crate::pac::timer::Timer> {
    /// Number of this timer
    const INDEX: usize;
}

/// A timer peripheral instance usable by the HAL timer driver.
#[allow(private_bounds)]
pub trait Instance: SealedInstance {
    /// Interrupt of this timer instance
    type Interrupt: interrupt::typelevel::Interrupt;
    /// Capture/Compare channels of this timer instance: [`Channels3`] or [`Channels4`]
    #[allow(private_bounds)]
    type Channels<'d>: SealedChannels<'d, Self> + Format;
    /// PWM channels of this timer instance: [`pwm::Channels3`] or [`pwm::Channels4`]
    #[allow(private_bounds)]
    type PwmChannels<'d>: SealedChannels<'d, Self> + Format;
}

/// Implement [`Instance`] for the timers of the chip: singleton, registers and interrupt, number, and channels
macro_rules! impl_instances {
    ($($timer:ident: $regs:ident, $index:literal, $channels:ident;)+) => {
        $(
            $crate::impl_registers!($timer: $crate::pac::timer::Timer = $regs);
            impl $crate::timer::SealedInstance for $crate::peripherals::$timer {
                const INDEX: usize = $index;
            }
            impl $crate::timer::Instance for $crate::peripherals::$timer {
                type Interrupt = $crate::interrupt::typelevel::$regs;
                type Channels<'d> = $crate::timer::$channels<'d, Self>;
                type PwmChannels<'d> = $crate::timer::pwm::$channels<'d, Self>;
            }
        )+

        /// Number of timers
        #[cfg(feature = "_efemb")]
        pub(crate) const TIMER_COUNT: usize = [$($index),+].len();
    };
}
pub(crate) use impl_instances;

/// Enable the clock of the timer, and stop it, with its interrupts disabled and their flags cleared
///
/// The interrupt is disabled in the NVIC.
fn halt<T: Instance>(peri: &Peri<'_, T>) {
    let p = peri.regs();

    T::Interrupt::disable();
    PeripheralClock::Timer(T::INDEX).enable();

    p.cmd().write(|w| w.set_stop(true));
    HfUser::Timer(T::INDEX).stop();
    p.ien().write_value(Default::default());
    p.ifc().write_value(Ifs(Interrupts::ALL.into()));
    // The ones of an earlier driver, or of the configuration before
    #[cfg(feature = "_efemb")]
    efemb::clear(T::INDEX, Interrupts::ALL);
}

/// [`halt`] the timer, with the reset values in the registers which don't belong to a channel: it counts all the 16 bits
/// up, without a prescaler
fn reset<T: Instance>(peri: &Peri<'_, T>) {
    let p = peri.regs();

    halt(peri);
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
/// clock.
///
/// Also the error for a number of ticks which isn't possible, see [`pwm::Ticks::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FrequencyError;

/// Timer interrupt handler, to be bound to the timer's interrupt (`TIMER0`, etc.) with
/// [`crate::bind_interrupts!`]
///
/// It clears the raised flags of the enabled interrupts, and passes them to the task awaiting `Timer::interrupt`
/// (with one of the `efemb-timdrv-*` features).
/// The flags of the disabled interrupts are left untouched, so that they can be polled.
///
/// In the mode [`Mode::Quadrature`], it also disables [`Interrupt::Overflow`] and [`Interrupt::Underflow`] when they are raised.
/// These flags can't be cleared before the counter moves on (errata TIMER_E202), so the interrupt would be raised without end.
/// Clear and enable them again after that.
pub struct InterruptHandler<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> interrupt::typelevel::Handler<T::Interrupt> for InterruptHandler<T> {
    unsafe fn on_interrupt() {
        let regs = T::REGS;
        let flags = Interrupts::new_unchecked(regs.if_().read().0 & regs.ien().read().0);

        // clear interrupt flags
        regs.ifc().write_value(Ifs(flags.into()));

        // Errata TIMER_E202: an encoder which rests at the top value or at 0 holds these flags
        if regs.ctrl().read().mode() == vals::CtrlMode::Qdec {
            let held = regs.if_().read().0 & flags.0 & Interrupts::QUADRATURE_HELD.0;
            if held != 0 {
                regs.ien().sc_clear(held);
            }
        }

        critical_section::with(|_| {
            // A one-shot timer stops by itself
            if !regs.status().read().running() {
                release_clock::<T>();
            }
        });

        #[cfg(feature = "_efemb")]
        efemb::on_interrupt(T::INDEX, flags);
        #[cfg(not(feature = "_efemb"))]
        let _ = flags;
    }
}

/// The timer has stopped, so it doesn't need its clock any more
///
/// Except if it's synchronized: other timers can start it at any time.
fn release_clock<T: Instance>() {
    if !T::REGS.ctrl().read().sync() {
        HfUser::Timer(T::INDEX).stop();
    }
}

/// Stops the timer when it's dropped
///
/// This is only a part of the [`Timer`], whose channels couldn't be moved out of it if it implemented `Drop` itself.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct StopOnDrop<'d, T: Instance> {
    peri: Peri<'d, T>,
}

impl<T: Instance> Drop for StopOnDrop<'_, T> {
    fn drop(&mut self) {
        let p = self.peri.regs();
        p.cmd().write(|w| w.set_stop(true));
        p.ctrl().modify(|w| w.set_sync(false));
        release_clock::<T>();
    }
}

/// Timer, which counts time or events
///
/// Dropping it stops the timer. While the timer is running, the chip sleeps in EM1, see [`crate::emu`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Timer<'d, T: Instance> {
    peri: Peri<'d, T>,
    _stop: StopOnDrop<'d, T>,
    /// Timer Capture/Compare channels
    pub channels: T::Channels<'d>,
}

impl<'d, T: Instance> Timer<'d, T> {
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
            _stop: StopOnDrop {
                // SAFETY: it only stops the timer
                peri: unsafe { peri.clone_unchecked() },
            },
            peri,
        };
        instance.configure(config);
        instance
    }

    /// The timer with another configuration, see [`Self::set_config`]
    #[must_use]
    pub fn with_config(mut self, config: &Config) -> Self {
        self.set_config(config);
        self
    }

    /// Change the configuration
    ///
    /// The timer stops, and counts from [`Config::count`] after the next [`Self::start`]. Only the interrupts of the new
    /// configuration are enabled, and all the flags are cleared, also the ones which `Timer::interrupt` hasn't returned
    /// yet. The channels keep their configuration, their values and their pins.
    pub fn set_config(&mut self, config: &Config) {
        halt(&self.peri);
        self.configure(config);
    }

    /// Write the configuration to the timer, which is stopped and has no interrupts, and enable its interrupt in the NVIC
    fn configure(&mut self, config: &Config) {
        let p = self.peri.regs();
        p.ctrl().write(|w| {
            w.set_mode(config.mode.to_pac());
            w.set_sync(config.synchronized);
            w.set_osmen(config.one_shot);
            w.set_clksel(config.clock.to_pac());
            w.set_presc(config.prescaler.to_pac());
        });
        p.cnt().write(|w| w.set_cnt(config.count));
        p.top().write(|w| w.set_top(config.top));
        if config.synchronized {
            HfUser::Timer(T::INDEX).start();
        }

        self.enable_interrupts(config.interrupts);
        T::Interrupt::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding` given to `Timer::new()`)
        unsafe { T::Interrupt::enable() };
    }

    /// Start Timer
    pub fn start(&mut self) {
        // The interrupt handler doesn't release the clock in between
        critical_section::with(|_| {
            HfUser::Timer(T::INDEX).start();
            self.peri.regs().cmd().write(|w| w.set_start(true));
        });
    }

    /// Stop Timer
    pub fn stop(&mut self) {
        self.peri.regs().cmd().write(|w| w.set_stop(true));
        release_clock::<T>();
    }

    /// Check if the Timer is running
    pub fn is_running(&self) -> bool {
        self.peri.regs().status().read().running()
    }

    /// Get Timer count value
    pub fn count(&self) -> u16 {
        self.peri.regs().cnt().read().cnt()
    }

    /// Set Timer count value
    pub fn set_count(&mut self, count: u16) {
        self.peri.regs().cnt().write(|w| w.set_cnt(count));
    }

    /// Wait for timer flag by polling the peripheral interrupt flag
    ///
    /// Timer must be running before calling this function, and the `flag` interrupt must **not** be enabled, otherwise
    /// the interrupt handler will clear the flag before it can be observed here.
    pub fn poll_for_interrupt(&mut self, flag: Interrupt) {
        self.clear_interrupt(flag);
        while !self.get_interrupt(flag) {
            cortex_m::asm::nop();
        }
        self.clear_interrupt(flag);
    }

    /// Enable single interrupt
    pub fn enable_interrupt(&mut self, flag: Interrupt) {
        self.enable_interrupts(Interrupts::new(flag));
    }

    /// Disable single interrupt
    pub fn disable_interrupt(&mut self, flag: Interrupt) {
        self.disable_interrupts(Interrupts::new(flag));
    }

    /// Get single interrupt flag
    pub fn get_interrupt(&self, flag: Interrupt) -> bool {
        self.get_interrupts().is_set(flag)
    }

    /// Set single interrupt flag
    pub fn set_interrupt(&mut self, flag: Interrupt) {
        self.set_interrupts(Interrupts::new(flag));
    }

    /// Clear single interrupt flag
    pub fn clear_interrupt(&mut self, flag: Interrupt) {
        self.clear_interrupts(Interrupts::new(flag));
    }

    /// Enable multiple interrupts
    pub fn enable_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ien().sc_set(flags.into());
    }

    /// Disable multiple interrupts
    pub fn disable_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ien().sc_clear(flags.into());
    }

    /// Get enabled interrupts
    pub fn enabled_interrupts(&self) -> Interrupts {
        Interrupts::new_unchecked(self.peri.regs().ien().read().0)
    }

    /// Get all interrupt flags
    pub fn get_interrupts(&self) -> Interrupts {
        Interrupts::new_unchecked(self.peri.regs().if_().read().0)
    }

    /// Set multiple interrupt flags
    pub fn set_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ifs().write_value(Ifs(flags.into()));
    }

    /// Clear multiple interrupt flags, also the ones which `Timer::interrupt` hasn't returned yet
    pub fn clear_interrupts(&mut self, flags: Interrupts) {
        // The interrupt handler doesn't store a new one in between
        critical_section::with(|_| {
            self.peri.regs().ifc().write_value(Ifs(flags.into()));
            #[cfg(feature = "_efemb")]
            efemb::clear(T::INDEX, flags);
        });
    }

    /// Async await for timer interrupt
    ///
    /// Returns the flags of the enabled interrupts which were raised since the last call, or since they were cleared.
    #[cfg(feature = "_efemb")]
    pub async fn interrupt(&mut self) -> Interrupts {
        efemb::InterruptsFuture::<T>::new().await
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct Interrupts(u32);

impl Interrupts {
    /// The flags which can't be cleared while a quadrature encoder rests (errata TIMER_E202)
    const QUADRATURE_HELD: Self = Self::new(Interrupt::Overflow).with_flag(Interrupt::Underflow);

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
    #[must_use]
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
pub struct Channel<'d, T: Instance, const CN: u8> {
    peri: Peri<'d, T>,
    input_pin: Option<Input<'d>>,
}

impl<'d, T: Instance, const CN: u8> Channel<'d, T, CN> {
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
    pub fn set_input_pin(&mut self, pin: Peri<'d, impl ChannelPin<T, CN>>, pull: Pull) {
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

impl<'d, T: Instance, const CN: u8> Drop for Channel<'d, T, CN> {
    fn drop(&mut self) {
        if self.input_pin.take().is_some() {
            let p = self.peri.regs();
            critical_section::with(|_| p.routepen().modify(|w| w.set_cc_pen(CN as usize, false)));
        }
    }
}

/// All the Capture/Compare channels of a timer
trait SealedChannels<'d, T: Instance> {
    /// The channels are turned off. The clock of the timer must be enabled.
    fn new(peri: &Peri<'d, T>) -> Self;
}

/// Define the channels of the timers which have `$count` of them
macro_rules! channels {
    ($name:ident, $channel:ident, $count:literal: $($field:ident $cn:literal),+) => {
        #[doc = concat!("Channels of a timer which has ", $count, " of them")]
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name<'d, T: Instance> {
            $(
                #[doc = concat!("Channel ", $cn)]
                pub $field: $channel<'d, T, $cn>,
            )+
        }

        impl<'d, T: Instance> SealedChannels<'d, T> for $name<'d, T> {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Counting mode (`MODE`)
    pub mode: Mode,
    /// Timer is started/stopped/reloaded by start/stop/reload commands in the other timers
    ///
    /// It then keeps the chip in EM1 also while it's stopped, see [`crate::emu`].
    pub synchronized: bool,
    /// One-shot counter mode enabled: the timer stops at the end of its period
    ///
    /// Enable [`Interrupt::Overflow`], or [`Interrupt::Underflow`] if it counts down. Otherwise, the chip can't enter EM2 before
    /// [`Timer::stop`].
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
    ///
    /// [`Interrupt::Overflow`] and [`Interrupt::Underflow`] are only raised once in this mode, see [`InterruptHandler`].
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

/// Timer Compare/Capture channel config
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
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
pub trait ChannelPin<T: Instance, const CN: u8>: Pin {
    /// `TIMERn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_division() {
        assert_eq!(div_round(10, 4), Some(3));
        assert_eq!(div_round(9, 4), Some(2));
        assert_eq!(div_round(u32::MAX, 1), Some(u32::MAX.into()));
        assert_eq!(div_round(0, u64::MAX), Some(0));
        assert_eq!(div_round(10, 0), None);
    }

    /// A new period keeps the duty cycle
    #[test]
    fn duty_for_another_period() {
        assert_eq!(scale_duty(50, 100, 200), 100);
        assert_eq!(scale_duty(50, 100, 3), 2);
        assert_eq!(scale_duty(1, 3, 2), 1);
        assert_eq!(scale_duty(0, 100, 65_535), 0);
        // 100 % stays 100 %, also if the duty was above the period
        assert_eq!(scale_duty(100, 100, 65_535), 65_535);
        assert_eq!(scale_duty(65_535, 100, 2), 2);
        assert_eq!(scale_duty(65_535, 65_535, 65_535), 65_535);
        // No period yet
        assert_eq!(scale_duty(5, 0, 100), 0);
    }

    #[test]
    fn prescalers() {
        assert_eq!(Prescaler::Div1.divider(), 1);
        assert_eq!(Prescaler::Div1024.divider(), 1024);
        assert!(Prescaler::ALL.is_sorted_by_key(|prescaler| prescaler.divider()));
    }
}
