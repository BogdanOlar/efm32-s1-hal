//! Clock Management Unit
//!

use crate::emu::HfUser;
use crate::gpio::Pin;
use crate::pac::{
    CRYOTIMER, MSC, WDOG0,
    cmu::vals::{Dbg, Hf, Hfclklepresc, HfprescPresc, Lfa, Lfb, Lfe, Selected},
    cryotimer::vals::Oscsel,
    msc,
    wdog::vals::Clksel,
};
use crate::{Registers, chip, peripherals};
use core::sync::atomic::{AtomicU32, Ordering};
use cortex_m::asm::nop;

crate::impl_registers!(Cmu: crate::pac::cmu::Cmu = CMU);

/// Default HF RCO frequency at Reset, in Hz
const DEFAULT_HF_RCO_FREQUENCY: u32 = 19_000_000;

/// Default LF RCO frequency at Reset, in Hz
const DEFAULT_LF_RCO_FREQUENCY: u32 = 32_768;

/// Default Ultra LF RCO frequency at Reset, in Hz
const DEFAULT_ULF_RCO_FREQUENCY: u32 = 1_000;

/// Frequency of the HFXO in Hz, as declared when it was last selected as a clock source
///
/// The frequencies of the crystals can't be read from the hardware, so they are remembered for the next [`Cmu`] drivers.
static HFXO_FREQUENCY: AtomicU32 = AtomicU32::new(40_000_000);

/// Frequency of the LFXO in Hz, as declared when it was last selected as a clock source
static LFXO_FREQUENCY: AtomicU32 = AtomicU32::new(32_768);

/// Clock tree configuration, applied by [`crate::init`] (see [`crate::Config`]) or [`Cmu::with_config`]
///
/// The default is the clock tree after reset: the HFRCO at 19 MHz, without prescalers. It needs no crystals, so it works
/// on every board.
///
/// ```rust,ignore
/// // 40 MHz crystal, and a 32.768 kHz crystal for the low energy timer
/// let clocks = ClockConfig {
///     lfa: Some(LfClockSource::LfXO(32_768)),
///     ..ClockConfig::hfxo(40_000_000)
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ClockConfig {
    /// High frequency clock source
    ///
    /// Selecting a crystal oscillator which isn't fitted on the board hangs, waiting for the oscillator to start.
    pub hf: HfClockSource,
    /// Prescaler of the high frequency clock (`HFCLK`)
    pub hf_prescaler: HfClockPrescaler,
    /// Prescaler of the high frequency peripheral clock (`HFPERCLK`)
    pub hf_per_prescaler: HfPerClockPrescaler,
    /// Low frequency A clock source (LETIMER), or `None` to leave it as it is (disabled after reset)
    ///
    /// For all the low frequency clocks: [`LfClockSource::LfXO`] also hangs without its crystal.
    pub lfa: Option<LfClockSource>,
    /// Low frequency B clock source (LEUART), or `None` to leave it as it is (disabled after reset)
    pub lfb: Option<LfBClockSource>,
    /// Low frequency E clock source (RTCC), or `None` to leave it as it is (disabled after reset)
    pub lfe: Option<LfClockSource>,
}

impl ClockConfig {
    /// Run from the HFRCO at 19 MHz, as after reset
    pub const fn hfrco() -> Self {
        Self {
            hf: HfClockSource::HfRco,
            hf_prescaler: HfClockPrescaler::Div1,
            hf_per_prescaler: HfPerClockPrescaler::MIN,
            lfa: None,
            lfb: None,
            lfe: None,
        }
    }

    /// Run from the board's high frequency crystal, of the given frequency in Hz
    pub const fn hfxo(freq: u32) -> Self {
        Self {
            hf: HfClockSource::HfXO(freq),
            ..Self::hfrco()
        }
    }
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self::hfrco()
    }
}

/// CMU driver
///
/// Created from the CMU peripheral singleton obtained from [`crate::init`]. The builder
/// methods ([`Cmu::with_hf_clk`], [`Cmu::with_lfb_clk`], ...) configure the clock tree and return
/// `Self` for chaining. Call [`Cmu::freeze`] to consume the driver and obtain the read-only
/// [`Clocks`] snapshot.
///
/// With an Embassy time driver, the clock of its timer can't be changed here, since the time would then pass at another
/// speed: `with_lfa_clk` is missing with the `efemb-timdrv-letim0-*` features, and `with_lfe_clk` with the
/// `efemb-timdrv-rtcc-*` ones. Select that clock in [`Config::clocks`](crate::Config::clocks), for [`crate::init`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Cmu {
    peri: embassy_hal_internal::Peri<'static, crate::peripherals::Cmu>,
    /// In-progress clock configuration (the partial `Clocks` being built)
    clocks: Clocks,
}

impl Cmu {
    /// Create a CMU driver from the peripheral singleton, reading the current clock tree state.
    ///
    /// The watchdog and cryotimer clocks are the exception: they are only known once they are configured with this
    /// driver.
    pub fn new(peri: embassy_hal_internal::Peri<'static, crate::peripherals::Cmu>) -> Self {
        Self {
            clocks: Clocks::from_registers(peri.regs()),
            peri,
        }
    }

    /// Freeze the clock configuration, consuming the CMU driver and returning the read-only
    /// [`Clocks`] snapshot.
    pub fn freeze(self) -> Clocks {
        self.clocks
    }

    /// Update the frequencies after a change of the clock tree
    fn update_clocks(&mut self) {
        self.clocks = Clocks {
            wdog_clk: self.clocks.wdog_clk,
            cryo_clk: self.clocks.cryo_clk,
            ..Clocks::from_registers(self.peri.regs())
        };
    }

    /// Configure the clock tree
    ///
    /// With an Embassy time driver, this leaves the clock of its timer as [`crate::init`] has set it, whatever `config` has
    /// for it: [`ClockConfig::lfa`] with the `efemb-timdrv-letim0-*` features, and [`ClockConfig::lfe`] with the
    /// `efemb-timdrv-rtcc-*` ones.
    pub fn with_config(self, config: &ClockConfig) -> Self {
        self.configure(
            config,
            !cfg!(feature = "_timdrv-letim0"),
            !cfg!(feature = "_timdrv-rtcc"),
        )
    }

    /// [`Self::with_config`] for [`crate::init`], which also selects the clock of the timer of the time driver
    pub(crate) fn with_init_config(self, config: &ClockConfig) -> Self {
        self.configure(config, true, true)
    }

    fn configure(self, config: &ClockConfig, with_lfa: bool, with_lfe: bool) -> Self {
        let mut cmu = self
            .with_hf_clk(config.hf, config.hf_prescaler)
            .with_hf_per_clk(config.hf_per_prescaler);
        if let Some(lfa) = config.lfa
            && with_lfa
        {
            cmu.set_lfa_clk(lfa);
        }
        if let Some(lfb) = config.lfb {
            cmu = cmu.with_lfb_clk(lfb);
        }
        if let Some(lfe) = config.lfe
            && with_lfe
        {
            cmu.set_lfe_clk(lfe);
        }
        cmu
    }

    /// Configure the High Frequency clock source and prescaler.
    pub fn with_hf_clk(mut self, clk_src: HfClockSource, prescaler: HfClockPrescaler) -> Self {
        let p = self.peri.regs();
        let prev_hf_clk = p.hfclkstatus().read().selected();
        let prev_freq = hf_src_clk(p);
        let freq = match clk_src {
            HfClockSource::HfXO(freq) => freq,
            HfClockSource::HfRco => DEFAULT_HF_RCO_FREQUENCY,
            #[cfg(not(feature = "_timdrv"))]
            HfClockSource::LfXO(freq) => freq,
            #[cfg(not(feature = "_timdrv"))]
            HfClockSource::LfRco => DEFAULT_LF_RCO_FREQUENCY,
        };

        // As long as one of these is set, the hardware keeps the HFXO on (RM 10.3.2.4.1)
        p.hfxoctrl().modify(|w| {
            w.set_autostartem0em1(false);
            w.set_autostartselem0em1(false);
        });

        // Prepare the memories and the Low Energy peripherals before going to a higher frequency
        if freq >= prev_freq {
            self.set_wait_states(freq);
        }

        let hf_clk = match clk_src {
            HfClockSource::HfXO(freq) => {
                p.oscencmd().write(|w| w.set_hfxoen(true));
                while !p.status().read().hfxordy() {
                    nop();
                }
                p.hfclksel().write(|w| w.set_hf(Hf::Hfxo));
                HFXO_FREQUENCY.store(freq, Ordering::Relaxed);
                Selected::Hfxo
            }
            HfClockSource::HfRco => {
                p.oscencmd().write(|w| w.set_hfrcoen(true));
                while !p.status().read().hfrcordy() {
                    nop();
                }
                p.hfclksel().write(|w| w.set_hf(Hf::Hfrco));
                Selected::Hfrco
            }
            #[cfg(not(feature = "_timdrv"))]
            HfClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                p.hfclksel().write(|w| w.set_hf(Hf::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
                Selected::Lfxo
            }
            #[cfg(not(feature = "_timdrv"))]
            HfClockSource::LfRco => {
                self.enable_lfrco_clock();
                p.hfclksel().write(|w| w.set_hf(Hf::Lfrco));
                Selected::Lfrco
            }
        };
        // The oscillator is ready, so this only takes a few clock cycles
        while p.hfclkstatus().read().selected() != hf_clk {
            nop();
        }

        // When going to a lower frequency, the wait states are needed until the clock has changed
        if freq <= prev_freq {
            self.set_wait_states(freq);
        }

        if prev_hf_clk != hf_clk {
            match prev_hf_clk {
                Selected::Hfrco => p.oscencmd().write(|w| w.set_hfrcodis(true)),
                Selected::Hfxo => {
                    p.oscencmd().write(|w| w.set_hfxodis(true));
                    // It must not be enabled again before that (RM 10.3.2.1.4)
                    while p.status().read().hfxoens() {
                        nop();
                    }
                }
                // Another clock can still come from it
                Selected::Lfrco | Selected::Lfxo => self.stop_unused_lf_oscillators(),
                _ => {}
            };
        }

        // The CPU wakes up from EM2 and EM3 with the HFRCO (RM 10.3.2.3), unless the hardware has to start the HFXO. It then lets the
        // CPU wait for the HFXO, so the clocks always have the frequencies which the drivers know.
        if hf_clk == Selected::Hfxo {
            p.hfxoctrl().modify(|w| w.set_autostartselem0em1(true));
        }
        match hf_clk {
            Selected::Lfxo | Selected::Lfrco => HfUser::SlowCpu.start(),
            _ => HfUser::SlowCpu.stop(),
        }

        // `HFCLKLEPRESC` is in the same register
        p.hfpresc()
            .modify(|w| w.set_presc(HfprescPresc::from_bits(prescaler as u8)));

        self.update_clocks();
        self
    }

    /// Set the wait states of the memories, and of the interface of the Low Energy peripherals, which the given
    /// frequency of `HFCLK` needs (RM 10.3.3)
    fn set_wait_states(&self, hf_clk: u32) {
        let p = self.peri.regs();
        let flash_wait_states = chip::FLASH_WAIT_STATES
            .iter()
            .filter(|max| hf_clk > **max)
            .count();

        // Writes to `MSC_READCTRL` have no effect while the registers of the MSC are locked, which they are after a
        // reset, unlike what the reset value of `MSC_LOCK` says in the reference manual
        const UNLOCK: u16 = 0x1B71;
        const LOCK: u16 = 0;
        let lock = MSC.lock();
        let was_locked = lock.read().lockkey().to_bits() != 0;
        lock.write(|w| w.set_lockkey(msc::vals::Lockkey::from_bits(UNLOCK)));
        MSC.readctrl()
            .modify(|w| w.set_mode(msc::vals::Mode::from_bits(flash_wait_states as u8)));
        if was_locked {
            lock.write(|w| w.set_lockkey(msc::vals::Lockkey::from_bits(LOCK)));
        }

        chip::set_ram_wait_states(hf_clk);
        p.ctrl().modify(|w| w.set_wshfle(hf_clk > 32_000_000));
    }

    /// Enable High Frequency Peripheral Clock
    pub fn with_hf_per_clk(mut self, prescaler: HfPerClockPrescaler) -> Self {
        let p = self.peri.regs();
        chip::set_hf_per_prescaler(p, prescaler.prescaler);

        p.ctrl().modify(|w| w.set_hfperclken(true));

        self.update_clocks();
        self
    }

    /// Configure the debug clock source.
    ///
    /// On the EFM32PG1B and EFM32JG1B, don't use [`DbgClockSource::AuxHfRco`] together with deep sleep: the oscillator has to be
    /// stopped before the chip enters EM2 (errata DBG_E201), which the HAL doesn't do.
    pub fn with_dbg_clk(self, clk_src: DbgClockSource) -> Self {
        let p = self.peri.regs();
        match clk_src {
            DbgClockSource::AuxHfRco => {
                if !p.status().read().auxhfrcoens() {
                    p.oscencmd().write(|w| w.set_auxhfrcoen(true));
                }
                while !p.status().read().auxhfrcordy() {
                    nop();
                }
                p.dbgclksel().write(|w| w.set_dbg(Dbg::Auxhfrco));
            }
            DbgClockSource::HfClk => {
                p.dbgclksel().write(|w| w.set_dbg(Dbg::Hfclk));
            }
        }

        self
    }

    /// Configure the Low Frequency A clock source.
    ///
    /// Missing with the `efemb-timdrv-letim0-*` features: the time driver counts this clock, and [`crate::init`] selects
    /// it, from [`Config::clocks`](crate::Config::clocks).
    #[cfg(not(feature = "_timdrv-letim0"))]
    pub fn with_lfa_clk(mut self, clk_src: LfClockSource) -> Self {
        self.set_lfa_clk(clk_src);
        self
    }

    fn set_lfa_clk(&mut self, clk_src: LfClockSource) {
        let p = self.peri.regs();
        PeripheralClock::Le.enable();

        match clk_src {
            LfClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                p.lfaclksel().write(|w| w.set_lfa(Lfa::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
            }
            LfClockSource::LfRco => {
                self.enable_lfrco_clock();
                p.lfaclksel().write(|w| w.set_lfa(Lfa::Lfrco));
            }
            LfClockSource::UlfRco => {
                p.lfaclksel().write(|w| w.set_lfa(Lfa::Ulfrco));
            }
        }

        self.update_clocks();
    }

    /// Configure the Low Frequency B clock source.
    pub fn with_lfb_clk(mut self, clk_src: LfBClockSource) -> Self {
        let p = self.peri.regs();
        match clk_src {
            LfBClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                p.lfbclksel().write(|w| w.set_lfb(Lfb::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
            }
            LfBClockSource::LfRco => {
                self.enable_lfrco_clock();
                p.lfbclksel().write(|w| w.set_lfb(Lfb::Lfrco));
            }
            LfBClockSource::UlfRco => {
                p.lfbclksel().write(|w| w.set_lfb(Lfb::Ulfrco));
            }
            LfBClockSource::HfClkLe(prescaler) => {
                let presc = match prescaler {
                    HfClkLePrescaler::Div2 => Hfclklepresc::Div2,
                    HfClkLePrescaler::Div4 => Hfclklepresc::Div4,
                };
                p.hfpresc().modify(|w| w.set_hfclklepresc(presc));
                p.lfbclksel().write(|w| w.set_lfb(Lfb::Hfclkle));
            }
        }

        PeripheralClock::Le.enable();

        self.update_clocks();
        self
    }

    /// Configure the Low Frequency E clock source.
    ///
    /// Missing with the `efemb-timdrv-rtcc-*` features: the time driver counts this clock, and [`crate::init`] selects
    /// it, from [`Config::clocks`](crate::Config::clocks).
    #[cfg(not(feature = "_timdrv-rtcc"))]
    pub fn with_lfe_clk(mut self, clk_src: LfClockSource) -> Self {
        self.set_lfe_clk(clk_src);
        self
    }

    fn set_lfe_clk(&mut self, clk_src: LfClockSource) {
        let p = self.peri.regs();
        match clk_src {
            LfClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                p.lfeclksel().write(|w| w.set_lfe(Lfe::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
            }
            LfClockSource::LfRco => {
                self.enable_lfrco_clock();
                p.lfeclksel().write(|w| w.set_lfe(Lfe::Lfrco));
            }
            LfClockSource::UlfRco => {
                p.lfeclksel().write(|w| w.set_lfe(Lfe::Ulfrco));
            }
        }

        PeripheralClock::Le.enable();

        self.update_clocks();
    }

    /// Configure the watchdog clock source.
    pub fn with_wdog_clk(mut self, clk_src: LfClockSource) -> Self {
        // The selection is in a register of the WDOG, which ignores writes without this clock (RM 12.3.1)
        PeripheralClock::Le.enable();
        let wdog_clk_freq = match clk_src {
            LfClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                WDOG0.ctrl().modify(|w| w.set_clksel(Clksel::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
                freq
            }
            LfClockSource::LfRco => {
                self.enable_lfrco_clock();
                WDOG0.ctrl().modify(|w| w.set_clksel(Clksel::Lfrco));
                DEFAULT_LF_RCO_FREQUENCY
            }
            LfClockSource::UlfRco => {
                WDOG0.ctrl().modify(|w| w.set_clksel(Clksel::Ulfrco));
                DEFAULT_ULF_RCO_FREQUENCY
            }
        };

        self.clocks.wdog_clk = Some(wdog_clk_freq);
        self
    }

    /// Configure the cryotimer clock source.
    pub fn with_cryo_clk(mut self, clk_src: LfClockSource) -> Self {
        // The selection is in a register of the CRYOTIMER, which ignores writes without its clock
        PeripheralClock::CryoTimer.enable();
        let cryo_clk_freq = match clk_src {
            LfClockSource::LfXO(freq) => {
                self.enable_lfxo_clock();
                CRYOTIMER.ctrl().modify(|w| w.set_oscsel(Oscsel::Lfxo));
                LFXO_FREQUENCY.store(freq, Ordering::Relaxed);
                freq
            }
            LfClockSource::LfRco => {
                self.enable_lfrco_clock();
                CRYOTIMER.ctrl().modify(|w| w.set_oscsel(Oscsel::Lfrco));
                DEFAULT_LF_RCO_FREQUENCY
            }
            LfClockSource::UlfRco => {
                CRYOTIMER.ctrl().modify(|w| w.set_oscsel(Oscsel::Ulfrco));
                DEFAULT_ULF_RCO_FREQUENCY
            }
        };

        self.clocks.cryo_clk = Some(cryo_clk_freq);
        self
    }

    /// Turn off the LFXO and the LFRCO if no clock comes from them
    ///
    /// The LFXO keeps running during a reset by the software or by a debugger, unlike the selections of the clocks.
    pub(crate) fn without_unused_lf_oscillators(self) -> Self {
        self.stop_unused_lf_oscillators();
        self
    }

    fn stop_unused_lf_oscillators(&self) {
        let p = self.peri.regs();
        let hf = p.hfclkstatus().read().selected();
        let lfa = p.lfaclksel().read().lfa();
        let lfb = p.lfbclksel().read().lfb();
        let lfe = p.lfeclksel().read().lfe();
        // These two have their own registers, which can only be read with a bus clock
        let wdog = PeripheralClock::Le
            .is_enabled()
            .then(|| WDOG0.ctrl().read().clksel());
        let cryo = PeripheralClock::CryoTimer
            .is_enabled()
            .then(|| CRYOTIMER.ctrl().read().oscsel());

        let is_lfxo_used = hf == Selected::Lfxo
            || lfa == Lfa::Lfxo
            || lfb == Lfb::Lfxo
            || lfe == Lfe::Lfxo
            || wdog == Some(Clksel::Lfxo)
            || cryo == Some(Oscsel::Lfxo);
        let is_lfrco_used = hf == Selected::Lfrco
            || lfa == Lfa::Lfrco
            || lfb == Lfb::Lfrco
            || lfe == Lfe::Lfrco
            || wdog == Some(Clksel::Lfrco)
            || cryo == Some(Oscsel::Lfrco);
        p.oscencmd().write(|w| {
            w.set_lfxodis(!is_lfxo_used);
            w.set_lfrcodis(!is_lfrco_used);
        });
    }

    /// Enable Low Frequency XO
    fn enable_lfxo_clock(&self) {
        let p = self.peri.regs();
        if !p.status().read().lfxoens() {
            // It must not be enabled again while it stops, which takes about 40 µs (RM 10.3.2.1.1)
            while p.status().read().lfxordy() {
                nop();
            }
            p.oscencmd().write(|w| w.set_lfxoen(true));
        }
        while !p.status().read().lfxordy() {
            nop();
        }
    }

    /// Enable Low Frequency RCO
    fn enable_lfrco_clock(&self) {
        let p = self.peri.regs();
        if !p.status().read().lfrcoens() {
            // It must not be enabled again while it stops, which takes about 40 µs (RM 10.3.2.1.1)
            while p.status().read().lfrcordy() {
                nop();
            }
            p.oscencmd().write(|w| w.set_lfrcoen(true));
        }
        while !p.status().read().lfrcordy() {
            nop();
        }
    }
}

/// Whether the low frequency B clock keeps running in EM2. EM3 also stops the peripherals which use the ULFRCO as this clock
pub(crate) fn is_lfb_clk_on_in_em2() -> bool {
    matches!(
        peripherals::Cmu::REGS.lfbclksel().read().lfb(),
        Lfb::Lfxo | Lfb::Lfrco
    )
}

/// Divide the clock of the timer of the capacitive sense module by `16 << shift`, with a `shift` of up to 3. Only while this clock
/// is off
#[cfg(all(csen, feature = "_efemb"))]
pub(crate) fn set_csen_timer_divider(shift: u8) {
    let cmu = peripherals::Cmu::REGS;
    let is_busy = || cmu.syncbusy().read().lfbpresc0();
    // The LEUARTs have their dividers in the same register, which can't be written again before the last change has
    // reached the domain of the clock (RM 4.3.1.1)
    while !critical_section::with(|_| {
        let ready = !is_busy();
        if ready {
            cmu.lfbpresc0()
                .modify(|w| w.set_csen(crate::pac::cmu::vals::Csen::from_bits(shift)));
        }
        ready
    }) {}
    while is_busy() {
        nop();
    }
}

/// Clock of a peripheral, which its driver enables
///
/// The peripherals share the registers of their clocks, so the drivers only change them through this type.
#[derive(Clone, Copy)]
pub(crate) enum PeripheralClock {
    Acmp(usize),
    CryoTimer,
    /// Registers of the capacitive sense module
    #[cfg(csen)]
    Csen,
    /// Timer of the capacitive sense module
    #[cfg(all(csen, feature = "_efemb"))]
    CsenTimer,
    Gpcrc,
    Gpio,
    I2c(usize),
    Ldma,
    /// Interface for the bus access to the Low Energy peripherals
    Le,
    LeTimer(usize),
    LeUart(usize),
    Prs,
    Rtcc,
    Timer(usize),
    /// USART or UART, by its number in `usart::SealedInstance`
    Usart(usize),
}

impl PeripheralClock {
    const REGS: crate::pac::cmu::Cmu = peripherals::Cmu::REGS;

    #[inline]
    pub(crate) fn enable(self) {
        self.set_enabled(true);
    }

    #[inline]
    pub(crate) fn disable(self) {
        self.set_enabled(false);
    }

    #[inline]
    pub(crate) fn is_enabled(self) -> bool {
        match self {
            Self::Acmp(n) => Self::REGS.hfperclken0().read().acmp(n),
            Self::CryoTimer => Self::REGS.hfperclken0().read().cryotimer(),
            #[cfg(csen)]
            Self::Csen => chip::csen_clock(Self::REGS),
            #[cfg(all(csen, feature = "_efemb"))]
            Self::CsenTimer => Self::REGS.lfbclken0().read().csen(),
            Self::Gpcrc => Self::REGS.hfbusclken0().read().gpcrc(),
            Self::Gpio => Self::REGS.hfbusclken0().read().gpio(),
            Self::I2c(n) => Self::REGS.hfperclken0().read().i2c(n),
            Self::Ldma => Self::REGS.hfbusclken0().read().ldma(),
            Self::Le => Self::REGS.hfbusclken0().read().le(),
            Self::LeTimer(n) => Self::REGS.lfaclken0().read().letimer(n),
            Self::LeUart(n) => Self::REGS.lfbclken0().read().leuart(n),
            Self::Prs => Self::REGS.hfbusclken0().read().prs(),
            Self::Rtcc => Self::REGS.lfeclken0().read().rtcc(),
            Self::Timer(n) => Self::REGS.hfperclken0().read().timer(n),
            Self::Usart(n) => chip::usart_clock(Self::REGS, n),
        }
    }

    /// The change is atomic, since an interrupt handler can create or drop a driver at any time
    ///
    /// This waits until a change of a low frequency clock has reached its clock domain. The register can't be written again
    /// before that (RM 4.3.1.1).
    #[inline]
    fn set_enabled(self, enabled: bool) {
        while !critical_section::with(|_| {
            let ready = !self.is_synchronizing();
            if ready {
                self.write(enabled);
            }
            ready
        }) {}
        while self.is_synchronizing() {
            nop();
        }
    }

    #[inline]
    fn write(self, enabled: bool) {
        match self {
            Self::Acmp(n) => Self::REGS.hfperclken0().modify(|w| w.set_acmp(n, enabled)),
            Self::CryoTimer => Self::REGS
                .hfperclken0()
                .modify(|w| w.set_cryotimer(enabled)),
            #[cfg(csen)]
            Self::Csen => chip::set_csen_clock(Self::REGS, enabled),
            #[cfg(all(csen, feature = "_efemb"))]
            Self::CsenTimer => Self::REGS.lfbclken0().modify(|w| w.set_csen(enabled)),
            Self::Gpcrc => Self::REGS.hfbusclken0().modify(|w| w.set_gpcrc(enabled)),
            Self::Gpio => Self::REGS.hfbusclken0().modify(|w| w.set_gpio(enabled)),
            Self::I2c(n) => Self::REGS.hfperclken0().modify(|w| w.set_i2c(n, enabled)),
            Self::Ldma => Self::REGS.hfbusclken0().modify(|w| w.set_ldma(enabled)),
            Self::Le => Self::REGS.hfbusclken0().modify(|w| w.set_le(enabled)),
            Self::LeTimer(n) => Self::REGS.lfaclken0().modify(|w| w.set_letimer(n, enabled)),
            Self::LeUart(n) => Self::REGS.lfbclken0().modify(|w| w.set_leuart(n, enabled)),
            Self::Prs => Self::REGS.hfbusclken0().modify(|w| w.set_prs(enabled)),
            Self::Rtcc => Self::REGS.lfeclken0().modify(|w| w.set_rtcc(enabled)),
            Self::Timer(n) => Self::REGS.hfperclken0().modify(|w| w.set_timer(n, enabled)),
            Self::Usart(n) => chip::set_usart_clock(Self::REGS, n, enabled),
        }
    }

    /// Whether the last change of the register hasn't reached the domain of the low frequency clock yet
    #[inline]
    fn is_synchronizing(self) -> bool {
        match self {
            Self::LeTimer(_) => Self::REGS.syncbusy().read().lfaclken0(),
            Self::LeUart(_) => Self::REGS.syncbusy().read().lfbclken0(),
            #[cfg(all(csen, feature = "_efemb"))]
            Self::CsenTimer => Self::REGS.syncbusy().read().lfbclken0(),
            Self::Rtcc => Self::REGS.syncbusy().read().lfeclken0(),
            _ => false,
        }
    }
}

/// Frequency of the selected high frequency clock source, before its prescaler
fn hf_src_clk(p: crate::pac::cmu::Cmu) -> u32 {
    match p.hfclkstatus().read().selected() {
        Selected::Hfxo => HFXO_FREQUENCY.load(Ordering::Relaxed),
        Selected::Lfxo => LFXO_FREQUENCY.load(Ordering::Relaxed),
        Selected::Lfrco => DEFAULT_LF_RCO_FREQUENCY,
        // The HFRCO is selected after reset
        _ => DEFAULT_HF_RCO_FREQUENCY,
    }
}

/// Frozen clock configuration snapshot
///
/// Created by [`Cmu::freeze`]. Contains the frequencies of all clock domains after the clock
/// tree has been configured. They can't change afterwards, since `freeze` has consumed the [`Cmu`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Clocks {
    /// High Frequency Peripheral Clock, in Hz
    hf_per_clk: u32,

    /// High Frequency Core Clock, in Hz
    hf_core_clk: u32,

    /// High Frequency Export Clock, in Hz
    hf_exp_clk: u32,

    /// High Frequency  Bus Clock, in Hz
    hf_bus_clk: u32,

    /// Low Frequency A Clock, in Hz
    lfa_clk: Option<u32>,

    /// Low Frequency B Clock, in Hz
    lfb_clk: Option<u32>,

    /// Low Frequency E Clock, in Hz
    lfe_clk: Option<u32>,

    /// Watch Dog Clock, in Hz
    wdog_clk: Option<u32>,

    /// Cryo Timer Clock, in Hz
    cryo_clk: Option<u32>,
}

impl Clocks {
    /// High Frequency Peripheral Clock
    pub fn hf_per_clk(&self) -> u32 {
        self.hf_per_clk
    }

    /// High Frequency Core Clock
    pub fn hf_core_clk(&self) -> u32 {
        self.hf_core_clk
    }

    /// High Frequency Export Clock
    pub fn hf_exp_clk(&self) -> u32 {
        self.hf_exp_clk
    }

    /// High Frequency  Bus Clock
    pub fn hf_bus_clk(&self) -> u32 {
        self.hf_bus_clk
    }

    /// Low Frequency A Clock, or `None` if it's off
    ///
    /// Select its source in [`ClockConfig::lfa`], or with `Cmu::with_lfa_clk` unless LETIMER0 is the Embassy time driver.
    pub fn lfa_clk(&self) -> Option<LfaClock> {
        self.lfa_clk.map(|frequency| LfaClock { frequency })
    }

    /// Low Frequency B Clock, or `None` if it's off
    ///
    /// Select its source in [`ClockConfig::lfb`], or with [`Cmu::with_lfb_clk`].
    pub fn lfb_clk(&self) -> Option<LfbClock> {
        self.lfb_clk.map(|frequency| LfbClock { frequency })
    }

    /// Low Frequency E Clock, or `None` if it's off
    ///
    /// Select its source in [`ClockConfig::lfe`], or with `Cmu::with_lfe_clk` unless the RTCC is the Embassy time driver.
    pub fn lfe_clk(&self) -> Option<LfeClock> {
        self.lfe_clk.map(|frequency| LfeClock { frequency })
    }

    /// Watch Dog Clock, or `None` if it's off
    ///
    /// Select its source with [`Cmu::with_wdog_clk`].
    pub fn wdog_clk(&self) -> Option<WdogClock> {
        self.wdog_clk.map(|frequency| WdogClock { frequency })
    }

    /// Cryo Timer Clock, or `None` if it's off
    ///
    /// Select its source with [`Cmu::with_cryo_clk`].
    pub fn cryo_clk(&self) -> Option<CryoClock> {
        self.cryo_clk.map(|frequency| CryoClock { frequency })
    }

    /// Calculate the frequencies from the state of the clock tree, except the watchdog and cryotimer clocks
    pub(crate) fn from_registers(p: crate::pac::cmu::Cmu) -> Self {
        let lfxo = LFXO_FREQUENCY.load(Ordering::Relaxed);

        let hf_clk_prescaler: u32 = p.hfpresc().read().presc().to_bits() as u32;
        let hf_clk_prescaler = hf_clk_prescaler + 1;
        let hf_clk = hf_src_clk(p) / hf_clk_prescaler;

        let hf_per_clk_prescaler: u32 = p.hfperpresc().read().presc().to_bits() as u32;
        let hf_per_clk_prescaler = hf_per_clk_prescaler + 1;
        let hf_per_clk = hf_clk / hf_per_clk_prescaler;

        let hf_core_clk_prescaler: u32 = p.hfcorepresc().read().presc().to_bits() as u32;
        let hf_core_clk_prescaler = hf_core_clk_prescaler + 1;
        let hf_core_clk = hf_clk / hf_core_clk_prescaler;

        let hf_exp_clk_prescaler: u32 = p.hfexppresc().read().presc().to_bits() as u32;
        let hf_exp_clk_prescaler = hf_exp_clk_prescaler + 1;
        let hf_exp_clk = hf_clk / hf_exp_clk_prescaler;

        let hf_bus_clk = hf_clk / chip::hf_bus_divider(p);

        let lfa_clk = match p.lfaclksel().read().lfa() {
            Lfa::Lfrco => Some(DEFAULT_LF_RCO_FREQUENCY),
            Lfa::Lfxo => Some(lfxo),
            Lfa::Ulfrco => Some(DEFAULT_ULF_RCO_FREQUENCY),
            _ => None,
        };
        let lfb_clk = match p.lfbclksel().read().lfb() {
            Lfb::Lfrco => Some(DEFAULT_LF_RCO_FREQUENCY),
            Lfb::Lfxo => Some(lfxo),
            // The values 0, 1, etc. divide by 2, 4, etc.
            Lfb::Hfclkle => Some(hf_bus_clk >> (p.hfpresc().read().hfclklepresc().to_bits() + 1)),
            Lfb::Ulfrco => Some(DEFAULT_ULF_RCO_FREQUENCY),
            _ => None,
        };
        let lfe_clk = match p.lfeclksel().read().lfe() {
            Lfe::Lfrco => Some(DEFAULT_LF_RCO_FREQUENCY),
            Lfe::Lfxo => Some(lfxo),
            Lfe::Ulfrco => Some(DEFAULT_ULF_RCO_FREQUENCY),
            _ => None,
        };

        Clocks {
            hf_per_clk,
            hf_core_clk,
            hf_exp_clk,
            hf_bus_clk,
            lfa_clk,
            lfb_clk,
            lfe_clk,
            wdog_clk: None,
            cryo_clk: None,
        }
    }
}

/// Source of the high frequency clocks, also of the one of the CPU
///
/// With one of the low frequency oscillators, the CPU can't read the counters of [`crate::timer_le`] and [`crate::rtcc`]
/// (RM 10.3.1.1). Trying it is a HardFault on the EFM32PG1B and EFM32JG1B. The others return a wrong value: on the EFM32GG11B, it's
/// mostly 0. An embassy time driver needs these counters, so both variants are missing with the `efemb-timdrv-*` features.
///
/// The chip then only sleeps in EM1, see [`crate::emu`].
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HfClockSource {
    /// High Frequency external oscillator, outputting the given declared frequency in Hz
    HfXO(u32),
    /// High Frequency Rco
    HfRco,
    /// Low Frequency external oscillator, outputting the given declared frequency in Hz
    #[cfg(not(feature = "_timdrv"))]
    LfXO(u32),
    /// Low Frequency Rco
    #[cfg(not(feature = "_timdrv"))]
    LfRco,
}

/// High Frequency Clock divider values
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HfClockPrescaler {
    /// Divider by 1
    Div1,
    /// Divider by 2
    Div2,
    /// Divider by 3
    Div3,
    /// Divider by 4
    Div4,
    /// Divider by 5
    Div5,
    /// Divider by 6
    Div6,
    /// Divider by 7
    Div7,
    /// Divider by 8
    Div8,
    /// Divider by 9
    Div9,
    /// Divider by 10
    Div10,
    /// Divider by 11
    Div11,
    /// Divider by 12
    Div12,
    /// Divider by 13
    Div13,
    /// Divider by 14
    Div14,
    /// Divider by 15
    Div15,
    /// Divider by 16
    Div16,
    /// Divider by 17
    Div17,
    /// Divider by 18
    Div18,
    /// Divider by 19
    Div19,
    /// Divider by 20
    Div20,
    /// Divider by 21
    Div21,
    /// Divider by 22
    Div22,
    /// Divider by 23
    Div23,
    /// Divider by 24
    Div24,
    /// Divider by 25
    Div25,
    /// Divider by 26
    Div26,
    /// Divider by 27
    Div27,
    /// Divider by 28
    Div28,
    /// Divider by 29
    Div29,
    /// Divider by 30
    Div30,
    /// Divider by 31
    Div31,
    /// Divider by 32
    Div32,
}

/// High Frequency Clock prescaler
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HfPerClockPrescaler {
    /// Raw divider value (`0` means divide by `1`)
    prescaler: u16,
}

impl HfPerClockPrescaler {
    /// Minimum prescaler value
    pub const MIN: Self = Self { prescaler: 0x000 };
    /// Maximum prescaler value
    pub const MAX: Self = Self { prescaler: 0x1FF };

    /// New Hf Peripheral Clock prescaler from a clock `divider` value
    ///
    /// `0 < divider <= 512`
    pub const fn try_from_divider(divider: u16) -> Result<Self, Error> {
        match divider {
            1..=512 => Ok(Self {
                prescaler: divider - 1,
            }),
            _ => Err(Error::InvalidHfPerDivider(divider)),
        }
    }

    /// Get the clock divider of this prescaler
    pub fn divider(&self) -> u16 {
        self.prescaler + 1
    }
}

/// Clock of the debug trace (SWO)
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DbgClockSource {
    /// Auxiliary high frequency RC oscillator, which this starts
    AuxHfRco,
    /// High Frequency Clock (i.e. the prescaled High Frequency Source Clock)
    HfClk,
}

/// Low Frequency clocks sources (used for LFACLK, LFECLK, WDOGCLK, CRYOCLK)
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfClockSource {
    /// Low Frequency External Oscillator
    LfXO(u32),

    /// Low Frequency Rco
    LfRco,

    /// Ultra Low Frequency Rco
    UlfRco,
}

impl LfClockSource {
    /// Frequency of the clock source, in Hz
    pub const fn frequency(&self) -> u32 {
        match self {
            Self::LfXO(freq) => *freq,
            Self::LfRco => DEFAULT_LF_RCO_FREQUENCY,
            Self::UlfRco => DEFAULT_ULF_RCO_FREQUENCY,
        }
    }
}

/// High and Low Frequency clock sources for LFBCLK only
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfBClockSource {
    /// High Frequency Clock Low Energy: the `HFBUSCLK`, divided by the prescaler
    HfClkLe(HfClkLePrescaler),

    /// Low Frequency External Oscillator
    LfXO(u32),

    /// Low Frequency Rco
    LfRco,

    /// Ultra Low Frequency Rco
    UlfRco,
}

/// Prescaler of the `HFCLKLE`, for [`LfBClockSource::HfClkLe`]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HfClkLePrescaler {
    /// Divide by 2, as after reset
    #[default]
    Div2,
    /// Divide by 4
    Div4,
}

/// The clocks which are off unless the program selects a source for them
///
/// A value only exists while its clock is on, so a driver which can't work without the clock takes it, instead of failing.
macro_rules! optional_clock {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name {
            frequency: u32,
        }

        impl $name {
            /// Frequency of the clock, in Hz
            pub const fn frequency(self) -> u32 {
                self.frequency
            }
        }
    };
}

optional_clock!(
    /// The low frequency A clock, which is on: the drivers of the low energy timer take it, since they can't work without
    ///
    /// From [`Clocks::lfa_clk`]. The clock can't change afterwards.
    LfaClock
);
optional_clock!(
    /// The low frequency B clock, which is on: the baud rate of the LEUART takes it
    ///
    /// From [`Clocks::lfb_clk`]. The clock can't change afterwards.
    LfbClock
);
optional_clock!(
    /// The low frequency E clock, which is on: the driver of the RTCC takes it, since it can't work without
    ///
    /// From [`Clocks::lfe_clk`]. The clock can't change afterwards.
    LfeClock
);
optional_clock!(
    /// The clock of the watchdog, which is on
    ///
    /// From [`Clocks::wdog_clk`]. The clock can't change afterwards.
    WdogClock
);
optional_clock!(
    /// The clock of the CRYOTIMER, which is on
    ///
    /// From [`Clocks::cryo_clk`]. The clock can't change afterwards.
    CryoClock
);

/// CMU Error
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid value for the Hf Peripheral Clock divider
    InvalidHfPerDivider(u16),
}

/// CMU Clock Output channel IDs
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum ClkOutId {
    /// CMU Clock Output 0
    #[default]
    Output0,
    /// CMU Clock Output 1
    Output1,
}

/// Location for CMU pin 0
/// Pins which can be used as CMU output implement this trait
pub trait ClkOut0Pin: Pin {
    /// Location value
    fn loc(&self) -> u8;
}

/// Location for CMU pin 1
/// Pins which can be used as CMU output implement this trait
pub trait ClkOut1Pin: Pin {
    /// Location value
    fn loc(&self) -> u8;
}

#[cfg(test)]
impl Clocks {
    /// The clocks of a tree without prescalers, for the tests of what is calculated from them. The low frequency clocks all
    /// have the frequency `lf`, or are off
    pub(crate) fn for_test(hf: u32, lf: Option<u32>) -> Self {
        Self {
            hf_per_clk: hf,
            hf_core_clk: hf,
            hf_exp_clk: hf,
            hf_bus_clk: hf,
            lfa_clk: lf,
            lfb_clk: lf,
            lfe_clk: lf,
            wdog_clk: lf,
            cryo_clk: lf,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hf_per_prescaler_limits() {
        assert_eq!(
            HfPerClockPrescaler::try_from_divider(1),
            Ok(HfPerClockPrescaler::MIN)
        );
        assert_eq!(
            HfPerClockPrescaler::try_from_divider(512),
            Ok(HfPerClockPrescaler::MAX)
        );
        assert_eq!(HfPerClockPrescaler::MIN.divider(), 1);
        assert_eq!(HfPerClockPrescaler::MAX.divider(), 512);
        for divider in [0, 513, u16::MAX] {
            assert_eq!(
                HfPerClockPrescaler::try_from_divider(divider),
                Err(Error::InvalidHfPerDivider(divider))
            );
        }
    }

    #[test]
    fn clock_config() {
        // In a constant, as the settings of an application
        const CONFIG: ClockConfig = ClockConfig {
            lfa: Some(LfClockSource::LfXO(32_768)),
            ..ClockConfig::hfxo(40_000_000)
        };

        assert_eq!(ClockConfig::default(), ClockConfig::hfrco());
        assert_eq!(CONFIG.hf, HfClockSource::HfXO(40_000_000));
        assert_eq!(CONFIG.hf_per_prescaler.divider(), 1);
        assert_eq!(CONFIG.lfa.map(|source| source.frequency()), Some(32_768));
        assert_eq!(LfClockSource::LfRco.frequency(), 32_768);
        assert_eq!(LfClockSource::UlfRco.frequency(), 1_000);
    }

    /// A clock only has a proof while it's on
    #[test]
    fn optional_clocks() {
        let clocks = Clocks::for_test(19_000_000, None);
        assert_eq!(clocks.lfa_clk(), None);
        assert_eq!(clocks.lfb_clk(), None);
        assert_eq!(clocks.lfe_clk(), None);

        let clocks = Clocks::for_test(19_000_000, Some(32_768));
        assert_eq!(clocks.lfa_clk().map(LfaClock::frequency), Some(32_768));
        assert_eq!(clocks.lfb_clk().map(LfbClock::frequency), Some(32_768));
        assert_eq!(clocks.lfe_clk().map(LfeClock::frequency), Some(32_768));
    }
}
