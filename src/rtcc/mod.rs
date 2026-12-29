//! Real Time Counter and Calendar
//!
//! [`RtTimer`] drives the RTCC in _normal_ mode: a 32 bit up-counter (`CNT`), ticked by a 15 bit pre-counter
//! (`PRECNT`) running on `LFECLK`, with three Capture/Compare channels.
//!
//! **NOTE**: the RTCC can keep its registers during a reset, depending on the kind of reset and on `RMU_CTRL` (RM 8.3.2), so
//! [`RtTimer::set_config`] always stops and fully reconfigures it.

#[cfg(feature = "_efemb")]
pub mod efemb;

use crate::{
    Registers, chip,
    cmu::{ClockOffError, Clocks, PeripheralClock},
    interrupt::{self, typelevel::Interrupt as _},
    pac::{
        msc::vals::Lockkey,
        rtcc::{regs::Ifs, vals},
    },
    peripherals, prs,
};
use cortex_m::asm::nop;
use embassy_hal_internal::Peri;

/// Rtcc Capture/Compare channel IDs
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum ChannelId {
    /// Rtcc Capture/Compare channel Id 0
    #[default]
    Ch0,
    /// Rtcc Capture/Compare channel Id 1
    Ch1,
    /// Rtcc Capture/Compare channel Id 2
    Ch2,
}

crate::impl_registers!(Rtcc: crate::pac::rtcc::Rtcc = RTCC);

/// RTCC interrupt handler, to be bound to the `RTCC` interrupt with [`crate::bind_interrupts!`]
///
/// It clears the raised flags of the enabled interrupts, and passes them to the task awaiting `RtTimer::interrupt`
/// (with one of the `efemb-timdrv-*` features).
/// The flags of the disabled interrupts are left untouched, so that they can be polled.
///
/// When the RTCC is the embassy time driver (`efemb-timdrv-rtcc-*` features), the time driver handles its interrupt
/// itself, and the `Rtcc` singleton isn't available.
pub struct InterruptHandler {
    _private: (),
}

impl interrupt::typelevel::Handler<interrupt::typelevel::RTCC> for InterruptHandler {
    unsafe fn on_interrupt() {
        let p = peripherals::Rtcc::REGS;
        let flags = Interrupts::new_unchecked(p.if_().read().0 & p.ien().read().0);

        // clear interrupt flags
        p.ifc().write_value(Ifs(flags.into()));

        #[cfg(feature = "_efemb")]
        efemb::on_interrupt(flags);
        #[cfg(not(feature = "_efemb"))]
        let _ = flags;
    }
}

/// RTCC timer (normal mode)
///
/// Dropping it stops the timer, and turns its clock off.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RtTimer<'d> {
    peri: Peri<'d, peripherals::Rtcc>,
}

impl<'d> RtTimer<'d> {
    /// Unlock code for `RTCC_LOCK` (RM 11.5.15)
    const UNLOCK_KEY: u16 = 0xAEE8;

    /// Instantiate a RtTimer driver
    ///
    /// The timer is stopped, until [`RtTimer::start`]. The `RTCC` interrupt must be bound to [`InterruptHandler`] with
    /// [`crate::bind_interrupts!`], and is enabled in the NVIC.
    ///
    /// The timer is clocked by the `LFECLK`, which must be configured, and must not change afterwards. This only fails if
    /// it's off: the registers of the timer can't be written then.
    pub fn new(
        peri: Peri<'d, peripherals::Rtcc>,
        _irq: impl interrupt::typelevel::Binding<interrupt::typelevel::RTCC, InterruptHandler> + 'd,
        clocks: &Clocks,
        config: &Config,
    ) -> Result<Self, ClockOffError> {
        clocks.lfe_clk().ok_or(ClockOffError)?;
        Ok(Self { peri }.with_config(config))
    }

    /// Build the RtTimer instance with the given config
    #[must_use]
    pub fn with_config(mut self, config: &Config) -> Self {
        self.set_config(config);
        self
    }

    /// Stop the timer, and configure it
    ///
    /// The timer has to be started with [`RtTimer::start`] afterwards. The `RTCC` interrupt is disabled in the NVIC
    /// while the timer is configured, and enabled afterwards.
    pub fn set_config(&mut self, config: &Config) {
        let p = self.peri.regs();

        interrupt::typelevel::RTCC::disable();

        // The RTCC survives a system reset, so it may have been locked by a previous run. On some chips, `RTCC_LOCK` must
        // only be written while the clock of the RTCC is off (errata RTCC_E203).
        PeripheralClock::Rtcc.enable();
        if p.lock().read().lockkey() != Lockkey::Unlocked {
            if chip::RTCC_LOCK_WITHOUT_CLOCK {
                PeripheralClock::Rtcc.disable();
            }
            p.lock()
                .write(|w| w.set_lockkey(Lockkey::from_bits(Self::UNLOCK_KEY)));
            PeripheralClock::Rtcc.enable();
        }

        // If CC1 was used as top value, a CCV1TOP wrap may be pending, which would make the first counter tick a wrap
        // to 0 (RM 11.3.1.1). Clear it by letting the counter tick once with a plain configuration.
        let ctrl = p.ctrl().read();
        if ctrl.enable() && ctrl.ccv1top() {
            p.cc(ChannelId::Ch1 as usize)
                .ctrl()
                .write(|w| w.set_mode(vals::CcCtrlMode::Off));
            p.ctrl().write(|w| w.set_enable(true));
            let count = p.cnt().read();
            while p.cnt().read() == count {
                nop()
            }
        }

        self.stop();
        // The RTCC survives a system reset, so calendar mode flags may have been left enabled by a previous run. This
        // also clears the flags of an earlier driver.
        self.disable_interrupts(Interrupts::ALL);
        self.clear_interrupts(Interrupts::ALL);

        // CCV1TOP must be set before (or when) the RTCC is enabled (RM 11.3.1.1), so the RTCC stays disabled here
        p.ctrl().write(|w| {
            w.set_debugrun(config.debug_run);
            w.set_preccv0top(config.precount_ccv0_top);
            w.set_ccv1top(config.ccv1_top);
            w.set_cntpresc(config.prescaler.to_pac());
            w.set_cnttick(config.counter_tick.into());
            w.set_oscfdeten(config.osc_fail_detection);
            // Normal mode, not the calendar
            w.set_cntmode(false);
        });
        p.precnt().write(|w| w.set_precnt(config.precount));
        p.cnt().write_value(config.count);

        for (channel, channel_config) in [ChannelId::Ch0, ChannelId::Ch1, ChannelId::Ch2]
            .into_iter()
            .zip(&config.channels)
        {
            self.set_channel_config(channel, channel_config);
        }

        self.enable_interrupts(config.interrupts);
        interrupt::typelevel::RTCC::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding` given to `RtTimer::new()`), or
        // handled by the embassy time driver
        unsafe { interrupt::typelevel::RTCC::enable() };
    }

    /// Configure a Capture/Compare channel
    pub fn set_channel_config(&mut self, channel: ChannelId, config: &ChannelConfig) {
        let cc = self.peri.regs().cc(channel as usize);

        cc.ctrl().write(|w| {
            w.set_mode(config.mode.to_pac());
            w.set_cmoa(config.output_action.to_pac());
            w.set_icedge(config.capture_edge.to_pac());
            w.set_prssel(vals::CcCtrlPrsSel::from_bits(config.capture_prs as u8));
            w.set_compbase(config.compare_base.into());
            w.set_compmask(config.compare_mask);
        });
        cc.ccv().write_value(config.value);
    }

    /// Start Timer
    pub fn start(&mut self) {
        self.peri.regs().ctrl().modify(|w| w.set_enable(true));
    }

    /// Stop Timer
    pub fn stop(&mut self) {
        self.peri.regs().ctrl().modify(|w| w.set_enable(false));
    }

    /// Check if the Timer is running
    pub fn is_running(&self) -> bool {
        self.peri.regs().ctrl().read().enable()
    }

    /// Get main counter value (`CNT`)
    pub fn count(&self) -> u32 {
        self.peri.regs().cnt().read()
    }

    /// Set main counter value (`CNT`)
    pub fn set_count(&mut self, count: u32) {
        self.peri.regs().cnt().write_value(count);
    }

    /// Get pre-counter value (`PRECNT`)
    pub fn precount(&self) -> u16 {
        self.peri.regs().precnt().read().precnt()
    }

    /// Set pre-counter value (`PRECNT`)
    ///
    /// **NOTE**: this may alter the period of the current main counter tick
    pub fn set_precount(&mut self, precount: u16) {
        self.peri.regs().precnt().write(|w| w.set_precnt(precount));
    }

    /// Get compare value (`CCV`) of the given channel
    pub fn compare(&self, channel: ChannelId) -> u32 {
        self.peri.regs().cc(channel as usize).ccv().read()
    }

    /// Set compare value (`CCV`) of the given channel
    pub fn set_compare(&mut self, channel: ChannelId, value: u32) {
        self.peri
            .regs()
            .cc(channel as usize)
            .ccv()
            .write_value(value);
    }

    /// Get the last captured value of the given channel (when configured as [`ChannelMode::Capture`])
    pub fn capture(&self, channel: ChannelId) -> u32 {
        self.compare(channel)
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

    /// Clear multiple interrupt flags, also the ones which [`RtTimer::interrupt`] hasn't returned yet
    pub fn clear_interrupts(&mut self, flags: Interrupts) {
        // The interrupt handler doesn't store a new one in between
        critical_section::with(|_| {
            self.peri.regs().ifc().write_value(Ifs(flags.into()));
            #[cfg(feature = "_efemb")]
            efemb::clear(flags);
        });
    }

    /// Async await for timer interrupt
    ///
    /// Returns the flags of the enabled interrupts which were raised since the last call, or since they were cleared.
    /// Only interrupts enabled with [`RtTimer::enable_interrupts`] (or [`Config::interrupts`]) will be returned.
    #[cfg(feature = "_efemb")]
    pub async fn interrupt(&mut self) -> Interrupts {
        efemb::interrupts().await
    }

    /// Async wait until the main counter reaches `value`, using the given Capture/Compare `channel`
    ///
    /// The channel is configured as [`ChannelMode::Compare`] against `CNT`, and its interrupt is only enabled while
    /// waiting. Since the compare match only triggers when `CNT` _becomes_ equal to `value`, a `value` which has
    /// already been reached will only match after the counter wraps around.
    #[cfg(feature = "_efemb")]
    pub async fn wait_for_count(&mut self, channel: ChannelId, value: u32) {
        let flag = match channel {
            ChannelId::Ch0 => Interrupt::Cc0,
            ChannelId::Ch1 => Interrupt::Cc1,
            ChannelId::Ch2 => Interrupt::Cc2,
        };

        self.set_channel_config(
            channel,
            &ChannelConfig {
                mode: ChannelMode::Compare,
                value,
                ..Default::default()
            },
        );
        self.clear_interrupt(flag);

        // Also if the future is dropped
        let p = self.peri.regs();
        let flags = Interrupts::new(flag);
        let _disable =
            embassy_hal_internal::drop::OnDrop::new(|| p.ien().modify(|w| w.0 &= !flags.0));
        p.ien().modify(|w| w.0 |= flags.0);

        // The other flags are kept for `interrupt`
        efemb::interrupt(flags).await;
    }
}

impl Drop for RtTimer<'_> {
    fn drop(&mut self) {
        self.stop();
        self.disable_interrupts(Interrupts::ALL);
        PeripheralClock::Rtcc.disable();
    }
}

/// RtTimer driver config
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Keep the timer running while the core is halted by the debugger (`DEBUGRUN`)
    pub debug_run: bool,
    /// Pre-counter tap used to tick the main counter, when [`Config::counter_tick`] is [`CounterTick::Prescaler`]
    /// (`CNTPRESC`)
    pub prescaler: Prescaler,
    /// Source of the main counter ticks (`CNTTICK`)
    pub counter_tick: CounterTick,
    /// The pre-counter wraps around when it reaches `CC0_CCV[14:0]` (`PRECCV0TOP`)
    pub precount_ccv0_top: bool,
    /// The main counter wraps around on a channel 1 compare match (`CCV1TOP`)
    ///
    /// On the EFM32PG1B and EFM32JG1B, this doesn't work with a prescaler: use [`Prescaler::Div1`] (errata RTCC_E201). On the
    /// EFM32PG12B, EFM32JG12B and EFM32GG11B, the counter can miss the match, and count on, if a register of the RTCC is written
    /// in the same clock cycle: only use its functions which take `&mut self` while the counter is far from the value of
    /// channel 1 (errata RTCC_E205).
    pub ccv1_top: bool,
    /// Set the [`Interrupt::OscFail`] flag if no `LFECLK` ticks are detected within one `ULFRCO` cycle (`OSCFDETEN`)
    pub osc_fail_detection: bool,
    /// Initial main counter value (`CNT`)
    pub count: u32,
    /// Initial pre-counter value (`PRECNT`)
    pub precount: u16,
    /// Capture/Compare channels configuration
    pub channels: [ChannelConfig; 3],
    /// Enabled interrupts
    pub interrupts: Interrupts,
}

impl Default for Config {
    fn default() -> Self {
        // match the register reset values
        Self {
            debug_run: false,
            prescaler: Prescaler::Div1,
            counter_tick: CounterTick::Prescaler,
            precount_ccv0_top: false,
            ccv1_top: false,
            osc_fail_detection: false,
            count: 0,
            precount: 0,
            channels: Default::default(),
            interrupts: Default::default(),
        }
    }
}

/// Divider between the `LFECLK` and the ticks of the main counter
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
    /// Divide by 2048
    Div2048,
    /// Divide by 4096
    Div4096,
    /// Divide by 8192
    Div8192,
    /// Divide by 16384
    Div16384,
    /// Divide by 32768
    Div32768,
}

impl Prescaler {
    /// Number by which the clock is divided
    pub const fn divider(self) -> u16 {
        1 << self as u8
    }

    const fn to_pac(self) -> vals::CntPresc {
        vals::CntPresc::from_bits(self as u8)
    }
}

/// Source of the main counter ticks
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CounterTick {
    /// The main counter ticks according to [`Config::prescaler`]
    #[default]
    Prescaler,
    /// The main counter ticks when the pre-counter matches `CC0_CCV[14:0]`
    Ccv0Match,
}

impl From<CounterTick> for bool {
    fn from(value: CounterTick) -> Self {
        value == CounterTick::Ccv0Match
    }
}

/// Capture/Compare channel configuration
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChannelConfig {
    /// Channel mode (`MODE`)
    pub mode: ChannelMode,
    /// Compare value (`CCV`)
    pub value: u32,
    /// What the compare value is compared against (`COMPBASE`)
    pub compare_base: CompareBase,
    /// Number of least significant bits excluded from the comparison (`COMPMASK`)
    pub compare_mask: u8,
    /// PRS output action on compare match (`CMOA`)
    pub output_action: OutputAction,
    /// Input capture edge (`ICEDGE`)
    pub capture_edge: CaptureEdge,
    /// Input capture PRS channel (`PRSSEL`)
    pub capture_prs: prs::ChannelId,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        // match the register reset values
        Self {
            mode: ChannelMode::Off,
            value: 0,
            compare_base: CompareBase::Cnt,
            compare_mask: 0,
            output_action: OutputAction::Pulse,
            capture_edge: CaptureEdge::Rising,
            capture_prs: prs::ChannelId::Ch0,
        }
    }
}

/// Capture/Compare channel mode
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ChannelMode {
    /// Channel turned off
    #[default]
    Off,
    /// Output compare
    Compare,
    /// Input capture of the main counter, on a PRS edge
    Capture,
}

impl ChannelMode {
    const fn to_pac(self) -> vals::CcCtrlMode {
        match self {
            Self::Off => vals::CcCtrlMode::Off,
            Self::Compare => vals::CcCtrlMode::Outputcompare,
            Self::Capture => vals::CcCtrlMode::Inputcapture,
        }
    }
}

/// PRS output of a channel on a compare match
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum OutputAction {
    /// A pulse of one clock cycle
    #[default]
    Pulse,
    /// Toggle the output
    Toggle,
    /// Clear the output
    Clear,
    /// Set the output
    Set,
}

impl OutputAction {
    const fn to_pac(self) -> vals::CcCtrlCmoa {
        match self {
            Self::Pulse => vals::CcCtrlCmoa::Pulse,
            Self::Toggle => vals::CcCtrlCmoa::Toggle,
            Self::Clear => vals::CcCtrlCmoa::Clear,
            Self::Set => vals::CcCtrlCmoa::Set,
        }
    }
}

/// Edges of the PRS channel which are captured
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

/// Compare base of a Capture/Compare channel
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CompareBase {
    /// `CNT` is compared against `CCV`
    #[default]
    Cnt,
    /// `{CNT[16:0], PRECNT[14:0]}` is compared against `CCV`
    PreCnt,
}

impl From<CompareBase> for bool {
    fn from(value: CompareBase) -> Self {
        value == CompareBase::PreCnt
    }
}

/// RTCC Interrupt Flags
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Interrupt {
    /// Main counter overflow interrupt flag
    #[default]
    Overflow,
    /// Channel 0 interrupt flag
    Cc0,
    /// Channel 1 interrupt flag
    Cc1,
    /// Channel 2 interrupt flag
    Cc2,
    /// Oscillator failure interrupt flag
    OscFail,
    /// Main counter tick interrupt flag
    CntTick,
    /// Minute tick interrupt flag (calendar mode only)
    MinTick,
    /// Hour tick interrupt flag (calendar mode only)
    HourTick,
    /// Day tick interrupt flag (calendar mode only)
    DayTick,
    /// Day of week overflow interrupt flag (calendar mode only)
    DayOfWeekOverflow,
    /// Month tick interrupt flag (calendar mode only)
    MonthTick,
}

/// Interrupt flags bitfield
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct Interrupts(u32);

impl Interrupts {
    /// All interrupt flags, including the calendar mode ones
    pub const ALL: Self = Self::new(Interrupt::Overflow)
        .with_flag(Interrupt::Cc0)
        .with_flag(Interrupt::Cc1)
        .with_flag(Interrupt::Cc2)
        .with_flag(Interrupt::OscFail)
        .with_flag(Interrupt::CntTick)
        .with_flag(Interrupt::MinTick)
        .with_flag(Interrupt::HourTick)
        .with_flag(Interrupt::DayTick)
        .with_flag(Interrupt::DayOfWeekOverflow)
        .with_flag(Interrupt::MonthTick);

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
