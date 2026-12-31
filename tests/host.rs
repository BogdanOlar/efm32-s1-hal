//! The HAL as an application sees it in its own tests on the computer
//!
//! The types which only hold or calculate values work there, so that the logic of an application can name them: settings,
//! errors, levels. What touches the chip doesn't: `init()` and the drivers. Run this with
//! `cargo test --target <host> --features <part>`, see `CLAUDE.md`. The tests in `testsuite/` are the ones for the chip.

use core::time::Duration;
use efm32_s1_hal::{
    Config, acmp,
    cmu::{ClockConfig, HfPerClockPrescaler, LfClockSource},
    crc, dma, emu,
    gpio::{self, Level, Pull},
    i2c, leuart, prs, rtcc, timer, timer_le,
    usart::{spi, uart},
};

/// The settings of a board, as constants next to the logic of an application
const CLOCKS: ClockConfig = ClockConfig {
    lfa: Some(LfClockSource::LfXO(32_768)),
    ..ClockConfig::hfxo(40_000_000)
};

/// A value which doesn't fit is a compile error
const SPI_DIVIDER: spi::Divider = match spi::Divider::new(19) {
    Ok(divider) => divider,
    Err(_) => panic!(),
};

const PWM_PERIOD: timer::pwm::Ticks = match timer::pwm::Ticks::new(1000) {
    Ok(ticks) => ticks,
    Err(_) => panic!(),
};

const TIMER_FLAGS: timer::Interrupts =
    timer::Interrupts::new(timer::Interrupt::Overflow).with_flag(timer::Interrupt::Cc0);

#[test]
fn settings() {
    let config = Config {
        clocks: CLOCKS,
        deep_sleep: true,
        ..Default::default()
    };
    assert_eq!(config.clocks.hf_per_prescaler, HfPerClockPrescaler::MIN);
    assert_ne!(config, Config::default());
    assert!(format!("{config:?}").contains("HfXO(40000000)"));

    assert_eq!(SPI_DIVIDER.get(), 19);
    assert_eq!(PWM_PERIOD.get(), 1000);
    assert!(TIMER_FLAGS.is_set(timer::Interrupt::Cc0));
}

#[test]
fn driver_configurations() {
    let uart = uart::Config::default()
        .with_parity(uart::Parity::Even)
        .with_stop_bits(uart::StopBits::Two);
    assert_ne!(uart, uart::Config::default());

    let leuart = leuart::Config::default().with_pull_up(true);
    assert_ne!(leuart, leuart::Config::default());

    let spi = spi::Config::new(spi::MODE_3, SPI_DIVIDER).with_bit_order(spi::BitOrder::LsbFirst);
    assert!(format!("{spi:?}").contains("LsbFirst"));

    let i2c = i2c::Config::new(i2c::Speed::Fast).with_timeout(Duration::from_millis(50));
    assert_ne!(i2c, i2c::Config::default());

    let timer = timer::Config {
        prescaler: timer::Prescaler::Div512,
        one_shot: true,
        top: 10,
        interrupts: TIMER_FLAGS,
        ..Default::default()
    };
    assert_eq!(timer.prescaler.divider(), 512);

    // The comparator as an oscillator for a touch pad
    let acmp = acmp::Config {
        full_bias: true,
        bias_prog: acmp::BiasProg::MAX,
        hist_0: acmp::Hysteresis {
            div_va: acmp::DivV::try_from_u8(0x30).unwrap(),
            ..Default::default()
        },
        input_sel: acmp::InputSelection {
            cs_res_sel: Some(acmp::CsResSel::Res7),
            neg_sel: acmp::InputSelect::VaDiv,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(acmp.hist_0.div_va.as_inner(), 0x30);
}

#[cfg(csen)]
#[test]
fn capacitive_sense_configuration() {
    use efm32_s1_hal::csen::{Average, Config, Gain};

    const CONFIG: Config = Config::new().with_average(Average::X16).with_gain(Gain::X4);
    assert_ne!(CONFIG, Config::default());
}

/// The settings and the errors can be copied, compared and printed, so that an application can keep them in its own types
#[test]
fn settings_and_errors_are_values() {
    fn value<T: Copy + Eq + core::fmt::Debug>() {}

    value::<Config>();
    value::<ClockConfig>();
    value::<emu::Supply>();
    value::<acmp::Config>();
    value::<crc::Algorithm<u16>>();
    value::<crc::Algorithm<u32>>();
    value::<dma::Error>();
    value::<dma::descriptor::TransferDescriptor>();
    value::<gpio::Error>();
    value::<i2c::Config>();
    value::<i2c::Error>();
    value::<leuart::Config>();
    value::<leuart::Error>();
    value::<prs::ChSource>();
    value::<rtcc::Config>();
    value::<rtcc::ChannelConfig>();
    value::<spi::Config>();
    value::<spi::Error>();
    value::<timer::Config>();
    value::<timer::ChannelConfig>();
    value::<timer_le::Config>();
    value::<uart::Config>();
    value::<uart::Error>();
    #[cfg(csen)]
    {
        value::<efm32_s1_hal::csen::Config>();
        value::<efm32_s1_hal::csen::Error>();
    }
}

/// Logic which decides by the error of a driver, and can be tested with a fake of it
fn is_worth_a_retry(error: i2c::Error) -> bool {
    matches!(
        error,
        i2c::Error::NoAcknowledge(i2c::NoAcknowledgeSource::Address) | i2c::Error::Timeout
    )
}

#[test]
fn errors() {
    use embedded_hal::i2c::Error as _;
    use embedded_io::Error as _;

    assert!(is_worth_a_retry(i2c::Error::Timeout));
    assert!(!is_worth_a_retry(i2c::Error::Bus));
    assert_eq!(i2c::Error::Bus.kind(), embedded_hal::i2c::ErrorKind::Bus);
    assert_eq!(
        i2c::Error::Overrun.kind(),
        embedded_hal::i2c::ErrorKind::Overrun
    );

    assert_eq!(
        uart::Error::Parity.kind(),
        embedded_io::ErrorKind::InvalidData
    );
    assert_eq!(uart::Error::Overrun.to_string(), "receiver overrun");
    // Both kinds of UART have the same errors
    let error: leuart::Error = uart::Error::Break;
    assert_eq!(error, leuart::Error::Break);
}

/// A fake of a pin can use the levels of the real one
#[test]
fn levels() {
    assert_eq!(Level::from(true), Level::High);
    assert!(!bool::from(Level::Low));
    assert_ne!(Pull::Up, Pull::Down);
}
