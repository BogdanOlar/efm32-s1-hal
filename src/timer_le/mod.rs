//! Low Energy Timer
//!

#[cfg(feature = "_efemb")]
pub mod efemb;

pub use crate::pac::letimer::vals::Repmode;
use crate::{
    Sealed,
    gpio::{Drive, Flex, Pin},
    interrupt::{self, typelevel::Interrupt as _},
    pac::{
        CMU,
        letimer::{
            regs::Ifs,
            vals::{Out0loc, Ufoa0},
        },
    },
    peripherals,
};
use core::marker::PhantomData;
use cortex_m::asm::nop;
use embassy_hal_internal::Peri;

/// LeTimer peripheral ID
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum LeTimerId {
    /// Low Energy Timer 0
    LeTimer0,
}

impl LeTimerId {
    /// Number of LeTimer peripherals
    pub const COUNT: usize = 1;
}

/// A low-energy timer peripheral instance usable by the HAL timer driver.
pub trait LeTimerInstance:
    Sealed + embassy_hal_internal::PeripheralType + Send + Sync + 'static
{
    /// PAC register block of this timer instance
    const REGS: crate::pac::letimer::LeTimer;
    /// Timer peripheral ID
    const ID: LeTimerId;
    /// Interrupt of this timer instance
    type Interrupt: interrupt::typelevel::Interrupt;

    /// Returns the chiptool PAC register-block handle for this timer instance.
    fn regs(&self) -> crate::pac::letimer::LeTimer {
        Self::REGS
    }

    /// Timer peripheral ID
    fn id(&self) -> LeTimerId {
        Self::ID
    }
}

impl Sealed for peripherals::LeTimer0 {}
impl LeTimerInstance for peripherals::LeTimer0 {
    const REGS: crate::pac::letimer::LeTimer = crate::pac::LETIMER0;
    const ID: LeTimerId = LeTimerId::LeTimer0;
    type Interrupt = interrupt::typelevel::LETIMER0;
}

/// LeTimer interrupt handler, to be bound to the timer's interrupt (`LETIMER0`) with [`crate::bind_interrupts!`]
///
/// It clears the raised flags of the enabled interrupts, and passes them to the task awaiting `LeTimer::interrupt`
/// (with one of the `efemb-timdrv-*` features).
/// The flags of the disabled interrupts are left untouched, so that they can be polled.
///
/// When `LETIMER0` is the embassy time driver (`efemb-timdrv-letim0-*` features), the time driver handles its
/// interrupt itself, and the `LeTimer0` singleton isn't available.
pub struct InterruptHandler<T: LeTimerInstance> {
    _phantom: PhantomData<T>,
}

impl<T: LeTimerInstance> interrupt::typelevel::Handler<T::Interrupt> for InterruptHandler<T> {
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

/// Low Energy timer
/// Timer
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeTimer<'d, T: LeTimerInstance> {
    peri: Peri<'d, T>,
}

impl<'d, T: LeTimerInstance> LeTimer<'d, T> {
    /// Instantiate a LeTimer driver
    ///
    /// The timer's interrupt must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], and is enabled in
    /// the NVIC.
    pub fn new(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        config: &Config,
    ) -> Self {
        Self::new_uninit(peri).with_config(config)
    }

    /// Instantiate an unitialized LeTimer driver
    pub(crate) const fn new_uninit(peri: Peri<'d, T>) -> Self {
        Self { peri }
    }

    /// Build the LeTimer instance with the given config
    #[must_use]
    pub fn with_config(mut self, config: &Config) -> Self {
        self.set_config(config);
        self
    }

    /// Configure timer
    ///
    /// The timer's interrupt is disabled in the NVIC while the timer is configured, and enabled afterwards.
    pub fn set_config(&mut self, config: &Config) {
        let p = self.peri.regs();

        T::Interrupt::disable();

        // Enable LE Timer
        CMU.lfaclken0()
            .modify(|w| w.set_letimer(self.peri.id() as usize, true));

        // Sync
        while CMU.syncbusy().read().lfaclken0() {
            nop()
        }

        self.stop();
        // make sure the timer is stopped
        self.wait_for_sync();
        self.disable_interrupts(Interrupts::ALL);
        self.clear_interrupts(Interrupts::ALL);

        p.ctrl().write(|w| {
            w.set_repmode(config.repeat_mode);
            w.set_comp0top(config.comp0_top);
            w.set_buftop(config.buffered_top);
            w.set_debugrun(config.debug_run);
        });
        p.cnt().write(|w| w.set_cnt(config.count));
        p.comp0().write(|w| w.set_comp0(config.comp0));
        p.comp1().write(|w| w.set_comp1(config.comp1));
        p.rep0().write(|w| w.set_rep0(config.rep0));
        p.rep1().write(|w| w.set_rep1(config.rep1));

        self.enable_interrupts(config.interrupts);
        T::Interrupt::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding` given to `LeTimer::new()`), or
        // handled by the embassy time driver
        unsafe { T::Interrupt::enable() };
    }

    /// Start Timer
    pub fn start(&mut self) {
        self.command(|w| w.set_start(true));
    }

    /// Stop Timer
    pub fn stop(&mut self) {
        self.command(|w| w.set_stop(true));
    }

    /// Clear Timer counter (`CNT`)
    pub fn clear(&mut self) {
        self.command(|w| w.set_clear(true));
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

    /// Get compare value (`COMPn`) of the given channel
    pub fn compare(&self, channel: ChannelId) -> u16 {
        let p = self.peri.regs();
        match channel {
            ChannelId::Ch0 => p.comp0().read().comp0(),
            ChannelId::Ch1 => p.comp1().read().comp1(),
        }
    }

    /// Set compare value (`COMPn`) of the given channel
    pub fn set_compare(&mut self, channel: ChannelId, value: u16) {
        let p = self.peri.regs();
        match channel {
            ChannelId::Ch0 => p.comp0().write(|w| w.set_comp0(value)),
            ChannelId::Ch1 => p.comp1().write(|w| w.set_comp1(value)),
        }
    }

    /// Get repeat counter value (`REPn`) of the given channel
    pub fn repeat(&self, channel: ChannelId) -> u8 {
        let p = self.peri.regs();
        match channel {
            ChannelId::Ch0 => p.rep0().read().rep0(),
            ChannelId::Ch1 => p.rep1().read().rep1(),
        }
    }

    /// Set repeat counter value (`REPn`) of the given channel
    pub fn set_repeat(&mut self, channel: ChannelId, value: u8) {
        let p = self.peri.regs();
        match channel {
            ChannelId::Ch0 => p.rep0().write(|w| w.set_rep0(value)),
            ChannelId::Ch1 => p.rep1().write(|w| w.set_rep1(value)),
        }
    }

    /// Wait for timer flag by polling the peripheral interrupt flag
    ///
    /// Timer must be running before calling this function, and the `flag` interrupt must **not** be enabled, otherwise
    /// the interrupt handler will clear the flag before it can be observed here.
    pub fn poll_for_interrupt(&mut self, flag: Interrupt) {
        self.clear_interrupt(flag);
        while !self.get_interrupt(flag) {
            nop();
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
        // Bit access (`sc_set`) doesn't work properly on the low energy peripherals (errata EFR_E201)
        self.peri.regs().ien().modify(|w| w.0 |= flags.0);
    }

    /// Disable multiple interrupts
    pub fn disable_interrupts(&mut self, flags: Interrupts) {
        // No bit access, see `enable_interrupts`
        self.peri.regs().ien().modify(|w| w.0 &= !flags.0);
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

    /// Clear multiple interrupt flags
    pub fn clear_interrupts(&mut self, flags: Interrupts) {
        self.peri.regs().ifc().write_value(Ifs(flags.into()));
    }

    /// Async await for timer interrupt
    ///
    /// Only interrupts enabled with [`LeTimer::enable_interrupts`] (or [`Config::interrupts`]) will be returned.
    #[cfg(feature = "_efemb")]
    pub async fn interrupt(&self) -> Interrupts {
        efemb::InterruptsFuture::new(unsafe { self.peri.clone_unchecked() }).await
    }

    /// Write `CMD` register,
    /// Waits for any ongoing commands to synchronize before executing the new one
    fn command(&mut self, f: impl FnOnce(&mut crate::pac::letimer::regs::Cmd)) {
        // A CMD write while a previous command is still pending isn't supported (RM 4.3.1)
        self.wait_for_sync();
        self.peri.regs().cmd().write(f);
    }

    /// Wait for `command` to be synchronized
    fn wait_for_sync(&self) {
        while self.peri.regs().syncbusy().read().cmd() {
            nop()
        }
    }

    /// Convert timer to a PWM output on `pin`
    ///
    /// The pin is configured as a push-pull output, and disconnected when the [`LeTimerPwm`] is dropped.
    pub fn into_ch0_pwm(self, pin: Peri<'d, impl LeTimerPin<T, 0>>) -> LeTimerPwm<'d, T, 0> {
        let le_timer = self.peri.regs();
        let loc = pin.loc();
        let mut pin = Flex::new(pin);
        pin.set_as_output(Drive::Primary);

        le_timer.rep0().write(|w| w.set_rep0(1));
        le_timer.comp0().write(|w| w.set_comp0(1000));
        le_timer.comp1().write(|w| w.set_comp1(500));
        le_timer.routepen().write(|w| w.set_out0pen(true));
        le_timer
            .routeloc0()
            .write(|w| w.set_out0loc(Out0loc::from_bits(loc)));
        le_timer.ctrl().write(|w| {
            w.set_comp0top(true);
            w.set_ufoa0(Ufoa0::Pwm)
        });

        // start timer
        le_timer.cmd().write(|w| w.set_start(true));

        // Sync
        while le_timer.syncbusy().read().cmd() {
            nop()
        }

        LeTimerPwm { timer: self, pin }
    }
}

/// LeTimer driver config
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Repeat mode (`REPMODE`)
    pub repeat_mode: Repmode,
    /// `COMP0` is used as the top value (reload value for `CNT` on underflow) instead of `0xFFFF` (`COMP0TOP`)
    pub comp0_top: bool,
    /// Load `COMP1` into `COMP0` when `REP0` reaches zero (`BUFTOP`)
    pub buffered_top: bool,
    /// Keep the timer running while the core is halted by the debugger (`DEBUGRUN`)
    pub debug_run: bool,
    /// Initial counter value (`CNT`)
    pub count: u16,
    /// Compare value 0 (`COMP0`)
    pub comp0: u16,
    /// Compare value 1 (`COMP1`)
    pub comp1: u16,
    /// Repeat counter 0 (`REP0`)
    pub rep0: u8,
    /// Repeat counter 1 (`REP1`)
    pub rep1: u8,
    /// Enabled interrupts
    pub interrupts: Interrupts,
}

impl Default for Config {
    fn default() -> Self {
        // match the register reset values
        Self {
            repeat_mode: Repmode::Free,
            comp0_top: false,
            buffered_top: false,
            debug_run: false,
            count: 0,
            comp0: 0,
            comp1: 0,
            rep0: 0,
            rep1: 0,
            interrupts: Default::default(),
        }
    }
}

/// LeTimer Compare Channel ID
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum ChannelId {
    /// LeTimer Compare Channel ID 0
    #[default]
    Ch0,
    /// LeTimer Compare Channel ID 1
    Ch1,
}

/// Low Energy Timer Interrupt Flags
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Interrupt {
    /// Comparator 0 interrupt flag
    #[default]
    Comp0,
    /// Comparator 1 interrupt flag
    Comp1,
    /// Underflow interrupt flag
    Underflow,
    /// Repeat 0 interrupt flag
    Rep0,
    /// Repeat 1 interrupt flag
    Rep1,
}

/// Interrupt flags bitfield
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct Interrupts(u32);

impl Interrupts {
    /// All interrupt flags
    pub const ALL: Self = Self::new(Interrupt::Comp0)
        .with_flag(Interrupt::Comp1)
        .with_flag(Interrupt::Underflow)
        .with_flag(Interrupt::Rep0)
        .with_flag(Interrupt::Rep1);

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

/// Low Energy Timer PWM
///
/// Dropping it stops the timer, and disconnects the pin.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeTimerPwm<'d, T: LeTimerInstance, const CN: u8> {
    timer: LeTimer<'d, T>,
    pin: Flex<'d>,
}

impl<'d, T: LeTimerInstance, const CN: u8> Drop for LeTimerPwm<'d, T, CN> {
    fn drop(&mut self) {
        // Disconnect the pin first, so that it doesn't glitch to its GPIO output level when it isn't routed any more
        self.pin.set_as_disconnected();
        self.timer
            .peri
            .regs()
            .routepen()
            .write_value(Default::default());
        self.timer.stop();
    }
}

/// Pins which can be routed to the output `CN` of the LE timer `T`
///
/// See the alternate functions `LETIM0_OUT0` and `LETIM0_OUT1` in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the pin of output {CN} of `{T}`",
    label = "this pin can't be routed to the LE timer output"
)]
pub trait LeTimerPin<T: LeTimerInstance, const CN: u8>: Pin {
    /// Value to be written to LETIMERn_ROUTELOC0 register for the Pin implementing this trait
    fn loc(&self) -> u8;
}

/// Implement [`LeTimerPin`] for a pin, at a location of an output of LETIMER0
macro_rules! impl_le_timer_channel_loc {
    ($channel:literal, $loc:literal, $pin:ident) => {
        impl LeTimerPin<peripherals::LeTimer0, $channel> for peripherals::$pin {
            fn loc(&self) -> u8 {
                $loc
            }
        }
    };
}

impl_le_timer_channel_loc!(0, 0, PA0);
impl_le_timer_channel_loc!(0, 1, PA1);
impl_le_timer_channel_loc!(0, 2, PA2);
impl_le_timer_channel_loc!(0, 3, PA3);
impl_le_timer_channel_loc!(0, 4, PA4);
impl_le_timer_channel_loc!(0, 5, PA5);
impl_le_timer_channel_loc!(0, 6, PB11);
impl_le_timer_channel_loc!(0, 7, PB12);
impl_le_timer_channel_loc!(0, 8, PB13);
impl_le_timer_channel_loc!(0, 9, PB14);
impl_le_timer_channel_loc!(0, 10, PB15);
impl_le_timer_channel_loc!(0, 11, PC6);
impl_le_timer_channel_loc!(0, 12, PC7);
impl_le_timer_channel_loc!(0, 13, PC8);
impl_le_timer_channel_loc!(0, 14, PC9);
impl_le_timer_channel_loc!(0, 15, PC10);
impl_le_timer_channel_loc!(0, 16, PC11);
impl_le_timer_channel_loc!(0, 17, PD9);
impl_le_timer_channel_loc!(0, 18, PD10);
impl_le_timer_channel_loc!(0, 19, PD11);
impl_le_timer_channel_loc!(0, 20, PD12);
impl_le_timer_channel_loc!(0, 21, PD13);
impl_le_timer_channel_loc!(0, 22, PD14);
impl_le_timer_channel_loc!(0, 23, PD15);
impl_le_timer_channel_loc!(0, 24, PF0);
impl_le_timer_channel_loc!(0, 25, PF1);
impl_le_timer_channel_loc!(0, 26, PF2);
impl_le_timer_channel_loc!(0, 27, PF3);
impl_le_timer_channel_loc!(0, 28, PF4);
impl_le_timer_channel_loc!(0, 29, PF5);
impl_le_timer_channel_loc!(0, 30, PF6);
impl_le_timer_channel_loc!(0, 31, PF7);

impl_le_timer_channel_loc!(1, 0, PA1);
impl_le_timer_channel_loc!(1, 1, PA2);
impl_le_timer_channel_loc!(1, 2, PA3);
impl_le_timer_channel_loc!(1, 3, PA4);
impl_le_timer_channel_loc!(1, 4, PA5);
impl_le_timer_channel_loc!(1, 5, PB11);
impl_le_timer_channel_loc!(1, 6, PB12);
impl_le_timer_channel_loc!(1, 7, PB13);
impl_le_timer_channel_loc!(1, 8, PB14);
impl_le_timer_channel_loc!(1, 9, PB15);
impl_le_timer_channel_loc!(1, 10, PC6);
impl_le_timer_channel_loc!(1, 11, PC7);
impl_le_timer_channel_loc!(1, 12, PC8);
impl_le_timer_channel_loc!(1, 13, PC9);
impl_le_timer_channel_loc!(1, 14, PC10);
impl_le_timer_channel_loc!(1, 15, PC11);
impl_le_timer_channel_loc!(1, 16, PD9);
impl_le_timer_channel_loc!(1, 17, PD10);
impl_le_timer_channel_loc!(1, 18, PD11);
impl_le_timer_channel_loc!(1, 19, PD12);
impl_le_timer_channel_loc!(1, 20, PD13);
impl_le_timer_channel_loc!(1, 21, PD14);
impl_le_timer_channel_loc!(1, 22, PD15);
impl_le_timer_channel_loc!(1, 23, PF0);
impl_le_timer_channel_loc!(1, 24, PF1);
impl_le_timer_channel_loc!(1, 25, PF2);
impl_le_timer_channel_loc!(1, 26, PF3);
impl_le_timer_channel_loc!(1, 27, PF4);
impl_le_timer_channel_loc!(1, 28, PF5);
impl_le_timer_channel_loc!(1, 29, PF6);
impl_le_timer_channel_loc!(1, 30, PF7);
impl_le_timer_channel_loc!(1, 31, PA0);
