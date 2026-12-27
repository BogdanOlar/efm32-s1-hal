//! Timer/Counter
//!

#[cfg(feature = "_efemb")]
pub mod efemb;

pub use crate::pac::timer::vals::{
    CcCtrlCmoa, CcCtrlIcEdge, CcCtrlIcEvCtrl, CcCtrlMode, CcCtrlPrsSel, CcLoc, Clksel, CtrlMode,
    Presc,
};
use crate::{
    Sealed, SingleCycleRMW,
    cmu::Clocks,
    gpio::{Drive, Flex, Pin},
    interrupt::{self, typelevel::Interrupt as _},
    pac::timer::regs::Ifs,
    peripherals, prs,
};
use core::{convert::Infallible, marker::PhantomData};
use embassy_hal_internal::Peri;
use embedded_hal::{
    delay::DelayNs,
    pwm::{ErrorType, SetDutyCycle},
};

/// Timer peripheral ID
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum TimerId {
    /// Timer0 peripheral
    Timer0,
    /// Timer1 peripheral
    Timer1,
}

impl TimerId {
    /// Number of Timer peripherals
    pub const COUNT: usize = 2;
}

/// A timer peripheral instance usable by the HAL timer driver.
pub trait TimerInstance: Sealed + embassy_hal_internal::PeripheralType + 'static {
    /// PAC register block of this timer instance
    const REGS: crate::pac::timer::Timer;
    /// Timer peripheral ID
    const ID: TimerId;
    /// Interrupt of this timer instance
    type Interrupt: interrupt::typelevel::Interrupt;
    /// Capture/Compare channels of this timer instance: [`Channels3`] or [`Channels4`]
    #[cfg(not(feature = "defmt"))]
    #[allow(private_bounds)]
    type Channels<'d>: SealedChannels<'d, Self> + core::fmt::Debug;
    /// Capture/Compare channels of this timer instance: [`Channels3`] or [`Channels4`]
    #[cfg(feature = "defmt")]
    #[allow(private_bounds)]
    type Channels<'d>: SealedChannels<'d, Self> + core::fmt::Debug + defmt::Format;

    /// Returns the chiptool PAC register-block handle for this timer instance.
    fn regs(&self) -> crate::pac::timer::Timer {
        Self::REGS
    }

    /// Timer peripheral ID
    fn id(&self) -> TimerId {
        Self::ID
    }
}

impl Sealed for peripherals::Timer0 {}
impl TimerInstance for peripherals::Timer0 {
    const REGS: crate::pac::timer::Timer = crate::pac::TIMER0;
    const ID: TimerId = TimerId::Timer0;
    type Interrupt = interrupt::typelevel::TIMER0;
    type Channels<'d> = Channels3<'d, Self>;
}

impl Sealed for peripherals::Timer1 {}
impl TimerInstance for peripherals::Timer1 {
    const REGS: crate::pac::timer::Timer = crate::pac::TIMER1;
    const ID: TimerId = TimerId::Timer1;
    type Interrupt = interrupt::typelevel::TIMER1;
    type Channels<'d> = Channels4<'d, Self>;
}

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

/// Timer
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
    /// the NVIC. The Capture/Compare channels are off, until they are configured with [`Channel::set_config`] or converted.
    pub fn new(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        config: &Config,
    ) -> Self {
        let p = peri.regs();

        T::Interrupt::disable();

        // Enable the timer peripheral clock for this instance.
        crate::pac::CMU
            .hfperclken0()
            .modify(|w| w.set_timer(peri.id() as usize, true));

        p.cmd().write(|w| w.set_stop(true));

        let mut instance = Self {
            channels: T::Channels::new(&peri),
            peri,
        };
        instance.disable_interrupts(Interrupts::ALL);
        instance.clear_interrupts(Interrupts::ALL);

        p.ctrl().write(|w| {
            w.set_mode(config.mode);
            w.set_sync(config.synchronized);
            w.set_osmen(config.one_shot);
            w.set_clksel(config.clock);
            w.set_presc(config.presc);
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
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channel<'d, T: TimerInstance, const CN: u8> {
    peri: Peri<'d, T>,
}

impl<'d, T: TimerInstance, const CN: u8> Channel<'d, T, CN> {
    /// The channel is turned off. The clock of the timer must be enabled.
    fn new(parent_peri: &Peri<'d, T>) -> Self {
        let mut channel = Self {
            peri: unsafe { parent_peri.clone_unchecked() },
        };
        channel.set_config(&CcConfig::default());
        channel
    }

    /// Set channel config
    pub fn set_config(&mut self, config: &CcConfig) {
        self.peri.regs().cc(CN as usize).ctrl().write(|w| {
            w.set_mode(config.mode);
            w.set_icedge(config.ic_edge_select);
            w.set_icevctrl(config.ic_event_control);
        });
        match config.input_sel {
            CcInputSel::Pin(loc) => {
                self.peri.regs().cc(CN as usize).ctrl().modify(|w| {
                    w.set_insel(false);
                });
                self.peri
                    .regs()
                    .routeloc0()
                    .modify(|w| w.set_cc_loc(CN as usize, loc));
            }
            CcInputSel::Prs(prs_channel_id) => {
                self.peri.regs().cc(CN as usize).ctrl().modify(|w| {
                    w.set_insel(true);
                    w.set_prssel(CcCtrlPrsSel::from_bits(prs_channel_id as u8));
                });
            }
        }
    }

    /// Convert timer channel to a PWM output on `pin`
    ///
    /// The pin is configured as a push-pull output, and disconnected when the [`ChannelPwm`] is dropped.
    pub fn into_pwm(self, pin: Peri<'d, impl TimerPin<T, CN>>) -> ChannelPwm<'d, T, CN> {
        let p = self.peri.regs();
        let loc = pin.loc();
        let mut pin = Flex::new(pin);
        pin.set_as_output(Drive::Primary);

        // FIXME: PWM - Set the resolution of the counter to MAX - 1 because if the timer is going to be split into
        // channels and any of them is used as PWM, we need to allow the PWM channel to set its compare value to TOP + 1
        // in order to achieve 100% duty cycle

        p.routeloc0()
            .modify(|w| w.set_cc_loc(CN as usize, loc));
        p.cc(CN as usize).ctrl().write(|w| {
            w.set_icedge(CcCtrlIcEdge::Both);
            w.set_cmoa(CcCtrlCmoa::Toggle);
            w.set_mode(CcCtrlMode::Pwm)
        });
        p.routepen().modify(|w| w.set_cc_pen(CN as usize, true));

        ChannelPwm {
            peri: self.peri,
            pin,
        }
    }

    /// Convert timer channel to a Delay
    ///
    /// The timer must be clocked by the (prescaled) `HFPERCLK` ([`Config::clock`]), and must be running during the
    /// delays. The channel is turned off, since only the counter is used.
    pub fn into_delay(self, clocks: &Clocks) -> ChannelDelay<'d, T, CN> {
        let p = self.peri.regs();

        p.cc(CN as usize)
            .ctrl()
            .write(|w| w.set_mode(CcCtrlMode::Off));

        ChannelDelay {
            peri: self.peri,
            hf_per_clk: clocks.hf_per_clk(),
        }
    }
}

/// All the Capture/Compare channels of a timer
trait SealedChannels<'d, T: TimerInstance> {
    /// The channels are turned off. The clock of the timer must be enabled.
    fn new(peri: &Peri<'d, T>) -> Self;
}

/// Capture/Compare channels of a timer which has 3
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channels3<'d, T: TimerInstance> {
    /// Capture/Compare channel 0
    pub ch0: Channel<'d, T, 0>,
    /// Capture/Compare channel 1
    pub ch1: Channel<'d, T, 1>,
    /// Capture/Compare channel 2
    pub ch2: Channel<'d, T, 2>,
}

impl<'d, T: TimerInstance> SealedChannels<'d, T> for Channels3<'d, T> {
    fn new(peri: &Peri<'d, T>) -> Self {
        Self {
            ch0: Channel::new(peri),
            ch1: Channel::new(peri),
            ch2: Channel::new(peri),
        }
    }
}

/// Capture/Compare channels of a timer which has 4
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channels4<'d, T: TimerInstance> {
    /// Capture/Compare channel 0
    pub ch0: Channel<'d, T, 0>,
    /// Capture/Compare channel 1
    pub ch1: Channel<'d, T, 1>,
    /// Capture/Compare channel 2
    pub ch2: Channel<'d, T, 2>,
    /// Capture/Compare channel 3
    pub ch3: Channel<'d, T, 3>,
}

impl<'d, T: TimerInstance> SealedChannels<'d, T> for Channels4<'d, T> {
    fn new(peri: &Peri<'d, T>) -> Self {
        Self {
            ch0: Channel::new(peri),
            ch1: Channel::new(peri),
            ch2: Channel::new(peri),
            ch3: Channel::new(peri),
        }
    }
}

/// Timer driver config
///
/// The channels have their own config, see [`Channel::set_config`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Counting mode for the Timer (`MODE`)
    pub mode: CtrlMode,
    /// Timer is started/stopped/reloaded by start/stop/reload commands in the other timers
    pub synchronized: bool,
    /// One-shot counter mode enabled
    pub one_shot: bool,
    /// Clock source for the timer (`CLKSEL`)
    pub clock: Clksel,
    /// Prescaling factor (`PRESC`)
    pub presc: Presc,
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
            mode: CtrlMode::Up,
            synchronized: false,
            one_shot: false,
            clock: Clksel::Preschfperclk,
            presc: Presc::Div1,
            count: Default::default(),
            // match the register default (makes sense since `count` defaults to `0` and `mode` to `Up`)
            top: u16::MAX,
            interrupts: Default::default(),
        }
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
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CcConfig {
    /// channel mode
    pub mode: CcCtrlMode,
    /// channel input select
    pub input_sel: CcInputSel,
    /// Input Capture Edge Select
    pub ic_edge_select: CcCtrlIcEdge,
    /// Input Capture Event Control
    pub ic_event_control: CcCtrlIcEvCtrl,
}

impl Default for CcConfig {
    fn default() -> Self {
        Self {
            mode: CcCtrlMode::Off,
            input_sel: Default::default(),
            ic_edge_select: CcCtrlIcEdge::Rising,
            ic_event_control: CcCtrlIcEvCtrl::Everyedge,
        }
    }
}

/// Timer Capture/Compare channel input selection
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CcInputSel {
    /// TIMERnCCx pin is selected
    Pin(CcLoc),
    /// PRS input (selected by PRSSEL) is selected
    Prs(prs::ChannelId),
}

impl Default for CcInputSel {
    fn default() -> Self {
        Self::Pin(CcLoc::Loc0)
    }
}

/// Specialize the timer channel to be used for delays
///
/// Delays are at least as long as requested. They get longer if the counter isn't read at least once per counter period,
/// i.e. if interrupts take too long, or if the timer has a very small `top` value.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChannelDelay<'d, T: TimerInstance, const CN: u8> {
    peri: Peri<'d, T>,
    /// Frequency of the timer clock before the timer's prescaler, in Hz
    hf_per_clk: u32,
}

impl<'d, T: TimerInstance, const CN: u8> DelayNs for ChannelDelay<'d, T, CN> {
    fn delay_ns(&mut self, ns: u32) {
        if ns == 0 {
            return;
        }

        let p = self.peri.regs();
        // Read the counter first, so that the calculations below are part of the delay
        let mut previous = p.cnt().read().cnt() as u32;

        let period = p.top().read().top() as u32 + 1;
        let ctrl = p.ctrl().read();
        let mode = ctrl.mode();
        // The prescaler divides by `2^PRESC`
        let ns_hz_per_tick = 1_000_000_000_u64 << ctrl.presc().to_bits();
        let ticks = (ns as u64 * self.hf_per_clk as u64).div_ceil(ns_hz_per_tick);
        // The current tick has already started, so it doesn't count
        let mut ticks_left = ticks as u32 + 1;

        // Accumulate the ticks elapsed between reads of the counter, instead of waiting for a compare match, which would
        // be missed if the counter got past the compare value before it was written
        loop {
            let count = p.cnt().read().cnt() as u32;
            let elapsed = match mode {
                CtrlMode::Up if count >= previous => count - previous,
                CtrlMode::Up => count + period - previous,
                CtrlMode::Down if count <= previous => previous - count,
                CtrlMode::Down => previous + period - count,
                // The direction changes at both ends, where a few ticks may be missed
                _ => count.abs_diff(previous),
            };
            if elapsed >= ticks_left {
                break;
            }
            ticks_left -= elapsed;
            previous = count;
        }
    }
}

/// PWM
///
/// Dropping it turns the channel off, and disconnects the pin.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChannelPwm<'d, T: TimerInstance, const CN: u8> {
    peri: Peri<'d, T>,
    pin: Flex<'d>,
}

impl<'d, T: TimerInstance, const CN: u8> Drop for ChannelPwm<'d, T, CN> {
    fn drop(&mut self) {
        // Disconnect the pin first, so that it doesn't glitch to its GPIO output level when it isn't routed any more
        self.pin.set_as_disconnected();

        let p = self.peri.regs();
        // The other channels of the timer can be in use, so only change the bit of this one (`CCnPEN` is bit n)
        p.routepen().sc_clear(1 << CN);
        p.cc(CN as usize)
            .ctrl()
            .write(|w| w.set_mode(CcCtrlMode::Off));
    }
}

impl<'d, T: TimerInstance, const CN: u8> SetDutyCycle for ChannelPwm<'d, T, CN> {
    fn max_duty_cycle(&self) -> u16 {
        // A 100% duty cycle is obtained by setting the channel Capture/Compare value to `top + 1`
        self.peri.regs().top().read().top().saturating_add(1)
    }

    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Self::Error> {
        self.peri
            .regs()
            .cc(CN as usize)
            .ccvb()
            .write(|w| w.set_ccvb(duty));

        Ok(())
    }
}

impl<'d, T: TimerInstance, const CN: u8> ErrorType for ChannelPwm<'d, T, CN> {
    type Error = Infallible;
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
    fn loc(&self) -> CcLoc;
}

/// Implement [`TimerPin`] for a pin, at a location of a timer channel
///
/// (timer, timer_channel, loc, pin), or without the timer if all the timers which have the channel use the same pins
macro_rules! impl_timer_channel_loc {
    // Only TIMER1 has a channel 3
    (3, $loc:expr, $pin:ident) => {
        impl_timer_channel_loc!(Timer1, 3, $loc, $pin);
    };
    ($channel:literal, $loc:expr, $pin:ident) => {
        impl_timer_channel_loc!(Timer0, $channel, $loc, $pin);
        impl_timer_channel_loc!(Timer1, $channel, $loc, $pin);
    };
    ($timer:ident, $channel:literal, $loc:expr, $pin:ident) => {
        impl TimerPin<peripherals::$timer, $channel> for peripherals::$pin {
            fn loc(&self) -> CcLoc {
                $loc
            }
        }
    };
}

impl_timer_channel_loc!(0, CcLoc::Loc0, PA0);
impl_timer_channel_loc!(0, CcLoc::Loc1, PA1);
impl_timer_channel_loc!(0, CcLoc::Loc2, PA2);
impl_timer_channel_loc!(0, CcLoc::Loc3, PA3);
impl_timer_channel_loc!(0, CcLoc::Loc4, PA4);
impl_timer_channel_loc!(0, CcLoc::Loc5, PA5);
impl_timer_channel_loc!(0, CcLoc::Loc6, PB11);
impl_timer_channel_loc!(0, CcLoc::Loc7, PB12);
impl_timer_channel_loc!(0, CcLoc::Loc8, PB13);
impl_timer_channel_loc!(0, CcLoc::Loc9, PB14);
impl_timer_channel_loc!(0, CcLoc::Loc10, PB15);
impl_timer_channel_loc!(0, CcLoc::Loc11, PC6);
impl_timer_channel_loc!(0, CcLoc::Loc12, PC7);
impl_timer_channel_loc!(0, CcLoc::Loc13, PC8);
impl_timer_channel_loc!(0, CcLoc::Loc14, PC9);
impl_timer_channel_loc!(0, CcLoc::Loc15, PC10);
impl_timer_channel_loc!(0, CcLoc::Loc16, PC11);
impl_timer_channel_loc!(0, CcLoc::Loc17, PD9);
impl_timer_channel_loc!(0, CcLoc::Loc18, PD10);
impl_timer_channel_loc!(0, CcLoc::Loc19, PD11);
impl_timer_channel_loc!(0, CcLoc::Loc20, PD12);
impl_timer_channel_loc!(0, CcLoc::Loc21, PD13);
impl_timer_channel_loc!(0, CcLoc::Loc22, PD14);
impl_timer_channel_loc!(0, CcLoc::Loc23, PD15);
impl_timer_channel_loc!(0, CcLoc::Loc24, PF0);
impl_timer_channel_loc!(0, CcLoc::Loc25, PF1);
impl_timer_channel_loc!(0, CcLoc::Loc26, PF2);
impl_timer_channel_loc!(0, CcLoc::Loc27, PF3);
impl_timer_channel_loc!(0, CcLoc::Loc28, PF4);
impl_timer_channel_loc!(0, CcLoc::Loc29, PF5);
impl_timer_channel_loc!(0, CcLoc::Loc30, PF6);
impl_timer_channel_loc!(0, CcLoc::Loc31, PF7);

impl_timer_channel_loc!(1, CcLoc::Loc0, PA1);
impl_timer_channel_loc!(1, CcLoc::Loc1, PA2);
impl_timer_channel_loc!(1, CcLoc::Loc2, PA3);
impl_timer_channel_loc!(1, CcLoc::Loc3, PA4);
impl_timer_channel_loc!(1, CcLoc::Loc4, PA5);
impl_timer_channel_loc!(1, CcLoc::Loc5, PB11);
impl_timer_channel_loc!(1, CcLoc::Loc6, PB12);
impl_timer_channel_loc!(1, CcLoc::Loc7, PB13);
impl_timer_channel_loc!(1, CcLoc::Loc8, PB14);
impl_timer_channel_loc!(1, CcLoc::Loc9, PB15);
impl_timer_channel_loc!(1, CcLoc::Loc10, PC6);
impl_timer_channel_loc!(1, CcLoc::Loc11, PC7);
impl_timer_channel_loc!(1, CcLoc::Loc12, PC8);
impl_timer_channel_loc!(1, CcLoc::Loc13, PC9);
impl_timer_channel_loc!(1, CcLoc::Loc14, PC10);
impl_timer_channel_loc!(1, CcLoc::Loc15, PC11);
impl_timer_channel_loc!(1, CcLoc::Loc16, PD9);
impl_timer_channel_loc!(1, CcLoc::Loc17, PD10);
impl_timer_channel_loc!(1, CcLoc::Loc18, PD11);
impl_timer_channel_loc!(1, CcLoc::Loc19, PD12);
impl_timer_channel_loc!(1, CcLoc::Loc20, PD13);
impl_timer_channel_loc!(1, CcLoc::Loc21, PD14);
impl_timer_channel_loc!(1, CcLoc::Loc22, PD15);
impl_timer_channel_loc!(1, CcLoc::Loc23, PF0);
impl_timer_channel_loc!(1, CcLoc::Loc24, PF1);
impl_timer_channel_loc!(1, CcLoc::Loc25, PF2);
impl_timer_channel_loc!(1, CcLoc::Loc26, PF3);
impl_timer_channel_loc!(1, CcLoc::Loc27, PF4);
impl_timer_channel_loc!(1, CcLoc::Loc28, PF5);
impl_timer_channel_loc!(1, CcLoc::Loc29, PF6);
impl_timer_channel_loc!(1, CcLoc::Loc30, PF7);
impl_timer_channel_loc!(1, CcLoc::Loc31, PA0);

impl_timer_channel_loc!(2, CcLoc::Loc0, PA2);
impl_timer_channel_loc!(2, CcLoc::Loc1, PA3);
impl_timer_channel_loc!(2, CcLoc::Loc2, PA4);
impl_timer_channel_loc!(2, CcLoc::Loc3, PA5);
impl_timer_channel_loc!(2, CcLoc::Loc4, PB11);
impl_timer_channel_loc!(2, CcLoc::Loc5, PB12);
impl_timer_channel_loc!(2, CcLoc::Loc6, PB13);
impl_timer_channel_loc!(2, CcLoc::Loc7, PB14);
impl_timer_channel_loc!(2, CcLoc::Loc8, PB15);
impl_timer_channel_loc!(2, CcLoc::Loc9, PC6);
impl_timer_channel_loc!(2, CcLoc::Loc10, PC7);
impl_timer_channel_loc!(2, CcLoc::Loc11, PC8);
impl_timer_channel_loc!(2, CcLoc::Loc12, PC9);
impl_timer_channel_loc!(2, CcLoc::Loc13, PC10);
impl_timer_channel_loc!(2, CcLoc::Loc14, PC11);
impl_timer_channel_loc!(2, CcLoc::Loc15, PD9);
impl_timer_channel_loc!(2, CcLoc::Loc16, PD10);
impl_timer_channel_loc!(2, CcLoc::Loc17, PD11);
impl_timer_channel_loc!(2, CcLoc::Loc18, PD12);
impl_timer_channel_loc!(2, CcLoc::Loc19, PD13);
impl_timer_channel_loc!(2, CcLoc::Loc20, PD14);
impl_timer_channel_loc!(2, CcLoc::Loc21, PD15);
impl_timer_channel_loc!(2, CcLoc::Loc22, PF0);
impl_timer_channel_loc!(2, CcLoc::Loc23, PF1);
impl_timer_channel_loc!(2, CcLoc::Loc24, PF2);
impl_timer_channel_loc!(2, CcLoc::Loc25, PF3);
impl_timer_channel_loc!(2, CcLoc::Loc26, PF4);
impl_timer_channel_loc!(2, CcLoc::Loc27, PF5);
impl_timer_channel_loc!(2, CcLoc::Loc28, PF6);
impl_timer_channel_loc!(2, CcLoc::Loc29, PF7);
impl_timer_channel_loc!(2, CcLoc::Loc30, PA0);
impl_timer_channel_loc!(2, CcLoc::Loc31, PA1);

impl_timer_channel_loc!(3, CcLoc::Loc0, PA3);
impl_timer_channel_loc!(3, CcLoc::Loc1, PA4);
impl_timer_channel_loc!(3, CcLoc::Loc2, PA5);
impl_timer_channel_loc!(3, CcLoc::Loc3, PB11);
impl_timer_channel_loc!(3, CcLoc::Loc4, PB12);
impl_timer_channel_loc!(3, CcLoc::Loc5, PB13);
impl_timer_channel_loc!(3, CcLoc::Loc6, PB14);
impl_timer_channel_loc!(3, CcLoc::Loc7, PB15);
impl_timer_channel_loc!(3, CcLoc::Loc8, PC6);
impl_timer_channel_loc!(3, CcLoc::Loc9, PC7);
impl_timer_channel_loc!(3, CcLoc::Loc10, PC8);
impl_timer_channel_loc!(3, CcLoc::Loc11, PC9);
impl_timer_channel_loc!(3, CcLoc::Loc12, PC10);
impl_timer_channel_loc!(3, CcLoc::Loc13, PC11);
impl_timer_channel_loc!(3, CcLoc::Loc14, PD9);
impl_timer_channel_loc!(3, CcLoc::Loc15, PD10);
impl_timer_channel_loc!(3, CcLoc::Loc16, PD11);
impl_timer_channel_loc!(3, CcLoc::Loc17, PD12);
impl_timer_channel_loc!(3, CcLoc::Loc18, PD13);
impl_timer_channel_loc!(3, CcLoc::Loc19, PD14);
impl_timer_channel_loc!(3, CcLoc::Loc20, PD15);
impl_timer_channel_loc!(3, CcLoc::Loc21, PF0);
impl_timer_channel_loc!(3, CcLoc::Loc22, PF1);
impl_timer_channel_loc!(3, CcLoc::Loc23, PF2);
impl_timer_channel_loc!(3, CcLoc::Loc24, PF3);
impl_timer_channel_loc!(3, CcLoc::Loc25, PF4);
impl_timer_channel_loc!(3, CcLoc::Loc26, PF5);
impl_timer_channel_loc!(3, CcLoc::Loc27, PF6);
impl_timer_channel_loc!(3, CcLoc::Loc28, PF7);
impl_timer_channel_loc!(3, CcLoc::Loc29, PA0);
impl_timer_channel_loc!(3, CcLoc::Loc30, PA1);
impl_timer_channel_loc!(3, CcLoc::Loc31, PA2);
