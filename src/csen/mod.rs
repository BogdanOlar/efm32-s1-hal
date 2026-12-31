//! Capacitive sense module (CSEN), for touch pads and sliders
//!
//! It measures the capacitance at a pin, and returns it as a number of 16 bits. A finger on a pad adds a few pF, which
//! raises the number. What a number means in pF depends on the [`Gain`], and on the board: compare it with what the same
//! pad returned before.
//!
//! ```rust,ignore
//! use efm32_s1_hal::csen::{Average, Config, CsenBlocking, Input};
//!
//! let p = efm32_s1_hal::init(Default::default());
//!
//! // The slider of the SLSTK3701A kit
//! let mut pads = [Input::new(p.PB6), Input::new(p.PB15), Input::new(p.PB4), Input::new(p.PA7)];
//! let mut csen = CsenBlocking::new(p.Csen, &Config::default().with_average(Average::X16));
//!
//! let untouched = csen.scan(&mut pads)?;
//! loop {
//!     let values = csen.scan(&mut pads)?;
//!     for (pad, (value, untouched)) in values.iter().zip(untouched).enumerate() {
//!         if value.saturating_sub(untouched) > 2000 {
//!             defmt::info!("pad {} is touched", pad);
//!         }
//!     }
//! }
//! ```
//!
//! With one of the `efemb-timdrv-*` features, `Csen` has the same functions as `async` ones, and can also wait for a touch
//! by itself, see `Csen::wait`. The module measures with its own clock, so the chip can sleep in EM2 meanwhile, and does
//! so with [`Config::deep_sleep`](crate::Config::deep_sleep).
//!
//! The pins which can be an [`Input`] are those of the analog buses `APORT1` and `APORT3`: see "CSEN Bus and Pin Mapping" in
//! the datasheet. Another analog peripheral which uses the same bus at the same time, such as a comparator, makes a
//! measurement fail with [`Error::Conflict`]. Unless [`Config::with_kelvin_sense`] is turned off, an input also needs the
//! bus of `APORT2` or `APORT4` with the same letter as its pin has there.
//!
//! Not supported yet: delta modulation, conversions which a PRS signal starts, and the DMA.
//!
//! Revisions A and B of the EFM32PG12B and EFM32JG12B, and revision A of the EFM32GG11B: the module may never finish a
//! measurement if the ADC was enabled before it (errata ADC_E224).

#[cfg(feature = "_efemb")]
mod efemb;

#[cfg(feature = "_efemb")]
pub use efemb::{Csen, InterruptHandler, Period, Wake, Weight, Window};

use crate::{
    Peri, Registers,
    cmu::PeripheralClock,
    gpio::{Flex, Pin},
    pac::csen::{
        regs::{Ctrl, Ien, Ifs},
        vals::{Acu, Cm, Inputsel, Sarcr, Singlesel, Stm},
    },
    peripherals,
};
use core::task::Poll;

crate::impl_registers!(Csen: crate::pac::csen::Csen = CSEN);

/// A pin which the capacitive sense module can measure
pub trait InputPin: Pin {
    /// Number of the input of the module, from 0 to 63: the channel of `APORT1`, or 32 plus the channel of `APORT3`
    fn input(&self) -> u8;
}

/// Implement [`InputPin`] for the pins of the chip, with the numbers of their inputs
macro_rules! impl_inputs {
    ($($pin:ident = $input:literal),+ $(,)?) => {
        $(
            impl $crate::csen::InputPin for $crate::peripherals::$pin {
                fn input(&self) -> u8 {
                    $input
                }
            }
        )+
    };
}
pub(crate) use impl_inputs;

/// A pin as an input of the capacitive sense module, for a touch pad
///
/// The pin is in analog mode. Dropping the input disconnects it.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Input<'d> {
    _pin: Flex<'d>,
    number: u8,
}

impl<'d> Input<'d> {
    /// Use the pin as an input
    pub fn new(pin: Peri<'d, impl InputPin>) -> Self {
        let number = pin.input();
        let mut pin = Flex::new(pin);
        pin.set_as_analog();
        Self { _pin: pin, number }
    }

    /// Its bit in `SCANMASK1` (the upper half) and `SCANMASK0`
    fn mask(&self) -> u64 {
        1 << self.number
    }
}

/// Bits of all the inputs
fn mask(inputs: &[Input]) -> u64 {
    inputs.iter().fold(0, |mask, input| mask | input.mask())
}

/// Resolution of a single sample. A sample takes one cycle of the module's clock per bit, of about 1.7 µs each
///
/// The values always have 16 bits: the lower ones are 0 with a lower resolution.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Resolution {
    /// 10 bits
    Bits10,
    /// 12 bits
    #[default]
    Bits12,
    /// 14 bits
    Bits14,
    /// 16 bits
    Bits16,
}

/// How many samples the module takes for a value, which is their average
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Average {
    /// One sample
    #[default]
    None,
    /// 2 samples
    X2,
    /// 4 samples
    X4,
    /// 8 samples
    X8,
    /// 16 samples
    X16,
    /// 32 samples
    X32,
    /// 64 samples
    X64,
}

/// Gain of the converter: with [`Gain::X8`], the highest value is reached with about a tenth of the capacitance of [`Gain::X1`]
///
/// The highest gain measures up to 68 pF, including the capacitance of the pin and its trace, and the lowest one 680 pF.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Gain {
    /// The lowest gain, for large capacitances and for several inputs at once
    X1,
    /// Gain 2 of 8
    X2,
    /// Gain 3 of 8
    X3,
    /// Gain 4 of 8
    X4,
    /// Gain 5 of 8
    X5,
    /// Gain 6 of 8
    X6,
    /// Gain 7 of 8
    X7,
    /// The highest gain, for touch pads
    #[default]
    X8,
}

/// Current which charges the pin. Less of it can help if there is a resistor between the pin and the pad: without one, the
/// values stay the same
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Drive {
    /// The full current
    #[default]
    Full,
    /// 1/8 of the full current
    Eighth1,
    /// 2/8 of the full current
    Eighth2,
    /// 3/8 of the full current
    Eighth3,
    /// 4/8 of the full current
    Eighth4,
    /// 5/8 of the full current
    Eighth5,
    /// 6/8 of the full current
    Eighth6,
    /// 7/8 of the full current
    Eighth7,
}

/// How long the pin is discharged for, before each sample. More can help if there is a resistor between the pin and the pad
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Discharge {
    /// The shortest time
    #[default]
    T0,
    /// Time 1 of 7
    T1,
    /// Time 2 of 7
    T2,
    /// Time 3 of 7
    T3,
    /// Time 4 of 7
    T4,
    /// Time 5 of 7
    T5,
    /// Time 6 of 7
    T6,
    /// The longest time
    T7,
}

/// How long the analog part warms up for before a measurement, in cycles of the module's clock
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum WarmUp {
    /// 3 cycles
    #[default]
    Cycles3,
    /// 4 cycles
    Cycles4,
    /// 5 cycles
    Cycles5,
    /// 6 cycles
    Cycles6,
}

/// Configuration of the capacitive sense drivers
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    resolution: Resolution,
    average: Average,
    noise_filter: bool,
    gain: Gain,
    drive: Drive,
    discharge: Discharge,
    warm_up: WarmUp,
    kelvin_sense: bool,
    ground_inactive: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    /// The default configuration, which is also [`Config::default`]. All of its functions also work in a `const`:
    ///
    /// ```rust,ignore
    /// const CONFIG: Config = Config::new().with_average(Average::X16);
    /// ```
    pub const fn new() -> Self {
        Self {
            resolution: Resolution::Bits12,
            average: Average::None,
            noise_filter: false,
            gain: Gain::X8,
            drive: Drive::Full,
            discharge: Discharge::T0,
            warm_up: WarmUp::Cycles3,
            kelvin_sense: true,
            ground_inactive: false,
        }
    }

    /// Set the resolution of a sample, by default 12 bits
    #[must_use]
    pub const fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = resolution;
        self
    }

    /// Set how many samples are averaged for a value, by default one
    #[must_use]
    pub const fn with_average(mut self, average: Average) -> Self {
        self.average = average;
        self
    }

    /// Enable or disable the filter for low frequency noise, such as the one of the mains. By default disabled
    ///
    /// The module then charges the pin for one sample and discharges it for the next one ("chopping"), which shifts the
    /// values a little. It needs at least two samples: with [`Average::None`], the driver uses [`Average::X2`].
    #[must_use]
    pub const fn with_noise_filter(mut self, enabled: bool) -> Self {
        self.noise_filter = enabled;
        self
    }

    /// Set the gain, by default the highest one
    #[must_use]
    pub const fn with_gain(mut self, gain: Gain) -> Self {
        self.gain = gain;
        self
    }

    /// Set the current which charges the pin, by default the full one
    #[must_use]
    pub const fn with_drive(mut self, drive: Drive) -> Self {
        self.drive = drive;
        self
    }

    /// Set how long the pin is discharged for, by default the shortest time
    #[must_use]
    pub const fn with_discharge(mut self, discharge: Discharge) -> Self {
        self.discharge = discharge;
        self
    }

    /// Set how long the analog part warms up for, by default the shortest time
    #[must_use]
    pub const fn with_warm_up(mut self, warm_up: WarmUp) -> Self {
        self.warm_up = warm_up;
        self
    }

    /// Measure the voltage of the pin through a second analog bus. By default enabled
    ///
    /// The resistance of the bus which charges the pin then makes no difference. Without it, the buses of `APORT2` and
    /// `APORT4` stay free for other peripherals.
    #[must_use]
    pub const fn with_kelvin_sense(mut self, enabled: bool) -> Self {
        self.kelvin_sense = enabled;
        self
    }

    /// Connect the other inputs of a [scan](CsenBlocking::scan) to ground while one of them is measured. By default disabled
    ///
    /// A finger on the pad next to the measured one then changes its value less.
    #[must_use]
    pub const fn with_ground_inactive(mut self, enabled: bool) -> Self {
        self.ground_inactive = enabled;
        self
    }
}

/// Error of a measurement
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[non_exhaustive]
pub enum Error {
    /// Another analog peripheral uses a bus of the input (APORT)
    Conflict,
    /// The list of inputs which are measured together is empty
    NoInput,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Conflict => f.write_str("another peripheral uses the analog bus of the input"),
            Self::NoInput => f.write_str("no input to measure"),
        }
    }
}

impl core::error::Error for Error {}

/// Capacitive sense driver which waits for its measurements in a loop
///
/// A measurement takes about 35 µs, and 20 µs more for each further sample of an [`Average`]. The module is only on
/// meanwhile. Dropping the driver also turns its clock off.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CsenBlocking<'d> {
    low_level: LowLevel<'d>,
}

impl<'d> CsenBlocking<'d> {
    /// Create the driver
    pub fn new(peri: Peri<'d, peripherals::Csen>, config: &Config) -> Self {
        Self {
            low_level: LowLevel::new(peri, config),
        }
    }

    /// Change the configuration
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Measure an input
    pub fn read(&mut self, input: &mut Input) -> Result<u16, Error> {
        self.low_level.start_single(input, 0);
        self.low_level.wait()
    }

    /// Measure each of the inputs, one after the other
    pub fn scan<const N: usize>(&mut self, inputs: &mut [Input; N]) -> Result<[u16; N], Error> {
        let all = mask(inputs);
        let mut values = [0; N];
        for (input, value) in inputs.iter().zip(&mut values) {
            self.low_level.start_single(input, all);
            *value = self.low_level.wait()?;
        }
        Ok(values)
    }

    /// Measure the capacitance of all the inputs together, which the module connects to each other meanwhile
    ///
    /// This shows that one of several pads is touched with a single measurement. Their capacitance may need a lower
    /// [`Gain`]: the value can't get higher than 65535.
    ///
    /// # Errors
    ///
    /// [`Error::NoInput`] if `inputs` is empty: the module would measure the highest value, as with too much capacitance.
    pub fn read_bonded(&mut self, inputs: &mut [Input]) -> Result<u16, Error> {
        if inputs.is_empty() {
            return Err(Error::NoInput);
        }
        self.low_level.start_bonded(inputs);
        self.low_level.wait()
    }
}

/// What the blocking and the async driver share
struct LowLevel<'d> {
    peri: Peri<'d, peripherals::Csen>,
    /// `CTRL` for one measurement of a single input which the software starts, without `EN`
    ctrl: Ctrl,
    ground_inactive: bool,
}

impl core::fmt::Debug for LowLevel<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Csen")
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for LowLevel<'_> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "Csen")
    }
}

impl<'d> LowLevel<'d> {
    fn new(peri: Peri<'d, peripherals::Csen>, config: &Config) -> Self {
        PeripheralClock::Csen.enable();

        let mut low_level = Self {
            peri,
            ctrl: Ctrl::default(),
            ground_inactive: false,
        };
        let regs = low_level.peri.regs();
        regs.ctrl().write(|_| {});
        regs.ien().write(|_| {});
        // The inputs of a scan get the same numbers as the ones of a bonded measurement (RM 41.6.2): the channels of
        // APORT1, then the ones of APORT3. The reset value connects nothing.
        for (n, first) in [Inputsel::Aport1ch0to7, Inputsel::Aport3ch0to7]
            .into_iter()
            .enumerate()
        {
            regs.scaninputsel(n).write(|w| {
                for group in 0..4 {
                    w.set_inputsel(group, Inputsel::from_bits(first as u8 + group as u8));
                }
            });
        }
        low_level.set_config(config);
        low_level
    }

    fn set_config(&mut self, config: &Config) {
        let regs = self.peri.regs();
        // Cancels a measurement
        regs.ctrl().write(|_| {});

        let mut ctrl = Ctrl::default();
        ctrl.set_stm(Stm::Start);
        ctrl.set_cm(Cm::Sgl);
        ctrl.set_sarcr(match config.resolution {
            Resolution::Bits10 => Sarcr::Clk10,
            Resolution::Bits12 => Sarcr::Clk12,
            Resolution::Bits14 => Sarcr::Clk14,
            Resolution::Bits16 => Sarcr::Clk16,
        });
        ctrl.set_acu(match config.average {
            // Chopping needs an even number of samples (RM 41.8)
            Average::None if config.noise_filter => Acu::Acc2,
            Average::None => Acu::Acc1,
            Average::X2 => Acu::Acc2,
            Average::X4 => Acu::Acc4,
            Average::X8 => Acu::Acc8,
            Average::X16 => Acu::Acc16,
            Average::X32 => Acu::Acc32,
            Average::X64 => Acu::Acc64,
        });
        ctrl.set_chopen(config.noise_filter);
        ctrl.set_localsens(!config.kelvin_sense);
        self.ctrl = ctrl;
        self.ground_inactive = config.ground_inactive;

        regs.timctrl()
            .modify(|w| w.set_warmupcnt(config.warm_up as u8));
        regs.anactrl().write(|w| {
            w.set_irefprog(config.gain as u8);
            w.set_idacirefs(config.drive as u8);
            w.set_trstprog(config.discharge as u8);
        });
    }

    /// Start a measurement with these settings. `mask` has the inputs to bond or to ground
    fn start(&mut self, ctrl: Ctrl, input: Singlesel, mask: u64) {
        let regs = self.peri.regs();
        // Cancels a measurement which nobody has waited for. The module is configured while it's off (RM 41.13.1).
        regs.ctrl().write(|_| {});
        regs.singlectrl().write(|w| w.set_singlesel(input));
        regs.scanmask(0).write_value(mask as u32);
        regs.scanmask(1).write_value((mask >> 32) as u32);
        regs.ctrl().write_value(ctrl);
        regs.ifc().write_value(Ifs(u32::MAX));
        regs.ctrl().modify(|w| w.set_en(true));
        if ctrl.stm() == Stm::Start {
            regs.cmd().write(|w| w.set_start(true));
        }
    }

    /// Start to measure one input. With [`Config::with_ground_inactive`], the other ones of `all` are connected to ground
    /// meanwhile
    fn start_single(&mut self, input: &Input, all: u64) {
        let mut ctrl = self.ctrl;
        // The mask also tells which pins to ground in this mode (RM 41.6.1). The measured one isn't, even if it's in the mask.
        ctrl.set_autognd(self.ground_inactive);
        self.start(ctrl, Self::single(input), all);
    }

    /// Start to measure all of these inputs at once
    fn start_bonded(&mut self, inputs: &[Input]) {
        let mut ctrl = self.ctrl;
        ctrl.set_mcen(true);
        self.start(ctrl, Singlesel::from_bits(0), mask(inputs));
    }

    /// Value of `SINGLESEL` for an input: the channels of `APORT1` are from 0x20 on, and the ones of `APORT3` from 0x60 on
    fn single(input: &Input) -> Singlesel {
        Singlesel::from_bits(match input.number {
            channel @ 0..32 => 0x20 + channel,
            other => 0x60 + (other - 32),
        })
    }

    /// The value, once the measurement is complete, or with `compare` once the comparator has accepted one
    fn poll(&mut self, compare: bool) -> Poll<Result<u16, Error>> {
        let regs = self.peri.regs();
        let flags = regs.if_().read();
        if flags.aportconflict() {
            self.stop();
            Poll::Ready(Err(Error::Conflict))
        } else if compare && flags.cmp() {
            // The timer goes on
            Poll::Ready(Ok(regs.data().read() as u16))
        } else if !compare && flags.conv() {
            let value = regs.data().read() as u16;
            // The module needs no current until the next one
            regs.ctrl().write(|_| {});
            Poll::Ready(Ok(value))
        } else {
            Poll::Pending
        }
    }

    /// Wait for the value
    fn wait(&mut self) -> Result<u16, Error> {
        loop {
            if let Poll::Ready(result) = self.poll(false) {
                return result;
            }
        }
    }

    /// Cancel a measurement, and disable the interrupts
    fn stop(&mut self) {
        let regs = self.peri.regs();
        regs.ien().write(|_| {});
        regs.ctrl().write(|_| {});
    }

    /// The interrupts which end a measurement
    #[cfg_attr(not(feature = "_efemb"), expect(dead_code))]
    fn interrupts(compare: bool) -> Ien {
        let mut interrupts = Ien::default();
        interrupts.set_aportconflict(true);
        interrupts.set_conv(!compare);
        interrupts.set_cmp(compare);
        interrupts
    }
}

impl Drop for LowLevel<'_> {
    fn drop(&mut self) {
        self.stop();
        PeripheralClock::Csen.disable();
    }
}
