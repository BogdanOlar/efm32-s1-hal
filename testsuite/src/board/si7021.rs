//! Si7021 humidity and temperature sensor, which all the kits have
//!
//! These checks run on every I2C driver.

use cortex_m::peripheral::DWT;
use defmt::{assert, assert_eq, info, unwrap};
use efm32_s1_hal::{
    gpio::{Drive, Level, Output, Pin},
    i2c::{Error, NoAcknowledgeSource},
    Peri,
};
use embedded_hal::i2c::{I2c, Operation};

pub const ADDRESS: u8 = 0x40;

/// Read the user register
const READ_USER: u8 = 0xE7;
/// Write the user register
const WRITE_USER: u8 = 0xE6;
/// Measure the temperature. The sensor holds SCL low until it's done.
const TEMPERATURE_HOLD: u8 = 0xE3;
/// Measure the temperature. The sensor doesn't acknowledge its address until it's done.
const TEMPERATURE_NO_HOLD: u8 = 0xF3;
/// Measure the humidity. The sensor holds SCL low until it's done.
const HUMIDITY_HOLD: u8 = 0xE5;

/// Value of the user register after the sensor is powered on
const USER_DEFAULT: u8 = 0x3A;
/// Bits of the user register which [`check_register`] changes: the resolution of the measurements
///
/// The sensor keeps them if a test fails in the middle, since it doesn't lose its power.
const USER_RESOLUTION: u8 = 0x81;

/// Power the sensor, and wait until it's ready
///
/// It's only off for a short time after the reset of the chip, so it keeps its registers and may still be sending a byte.
pub fn enable(pin: Peri<'static, impl Pin>) -> Output<'static> {
    let output = Output::new(pin, Level::High, Drive::Primary);
    // Up to 80 ms
    cortex_m::asm::delay(crate::CORE_CLOCK_MAX / 1_000 * 80);
    output
}

/// Checksum of the data which the sensor sends
fn crc(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ byte, |crc, _| match crc & 0x80 {
            0 => crc << 1,
            _ => crc << 1 ^ 0x31,
        })
    })
}

/// Check the value of the user register
fn check_user([value]: [u8; 1]) {
    assert_eq!(value & !USER_RESOLUTION, USER_DEFAULT);
}

/// The identification of the sensor, which has checksums, in transfers with one and with several operations
pub fn check_identification(i2c: &mut impl I2c<Error = Error>) {
    let mut a = [0; 8];
    unwrap!(i2c.write_read(ADDRESS, &[0xFA, 0x0F], &mut a));
    for i in [1, 3, 5, 7] {
        let bytes = [a[0], a[2], a[4], a[6]];
        assert_eq!(a[i], crc(&bytes[..=i / 2]), "checksum {}", i);
    }

    let mut b = [0; 6];
    unwrap!(i2c.write_read(ADDRESS, &[0xFC, 0xC9], &mut b));
    assert_eq!(b[2], crc(&b[..2]));
    assert_eq!(b[5], crc(&[b[0], b[1], b[3], b[4]]));
    // Si7021
    assert_eq!(b[0], 0x15);

    // Same as the first one, split into operations, some of them empty
    let (mut a0, mut a1, mut a2) = ([0; 1], [0; 5], [0; 2]);
    unwrap!(i2c.transaction(
        ADDRESS,
        &mut [
            Operation::Write(&[]),
            Operation::Write(&[0xFA]),
            Operation::Write(&[]),
            Operation::Write(&[0x0F]),
            Operation::Read(&mut []),
            Operation::Read(&mut a0),
            Operation::Read(&mut []),
            Operation::Read(&mut a1),
            Operation::Read(&mut a2),
            Operation::Read(&mut []),
        ]
    ));
    assert_eq!(a0, a[..1]);
    assert_eq!(a1, a[1..6]);
    assert_eq!(a2, a[6..]);

    // Two times write and read, without a STOP condition in between
    let (mut user, mut c) = ([0], [0; 6]);
    unwrap!(i2c.transaction(
        ADDRESS,
        &mut [
            Operation::Write(&[READ_USER]),
            Operation::Read(&mut user),
            Operation::Write(&[0xFC, 0xC9]),
            Operation::Read(&mut c),
        ]
    ));
    check_user(user);
    assert_eq!(c, b);
}

/// Write a register, with a STOP condition after the `write`, and read it back
pub fn check_register(i2c: &mut impl I2c<Error = Error>) {
    for value in [0x3B, 0xBA, USER_DEFAULT | USER_RESOLUTION, USER_DEFAULT] {
        unwrap!(i2c.write(ADDRESS, &[WRITE_USER, value]));
        // The sensor doesn't acknowledge a command during about 50 us, while it stores the value
        cortex_m::asm::delay(crate::CORE_CLOCK_MAX / 10_000);
        let mut read = [0];
        unwrap!(i2c.write(ADDRESS, &[READ_USER]));
        unwrap!(i2c.read(ADDRESS, &mut read));
        assert_eq!(read, [value]);
    }
}

/// Measurements during which the sensor holds SCL low, or doesn't acknowledge its address
pub fn check_measurements(i2c: &mut impl I2c<Error = Error>) {
    let check = |raw: [u8; 3]| {
        assert_eq!(raw[2], crc(&raw[..2]));
        u16::from_be_bytes([raw[0], raw[1]]) as i32
    };
    let celsius = |raw: i32| (raw * 1_757 / 65_536 - 469) / 10;

    let mut raw = [0; 3];
    let start = DWT::cycle_count();
    unwrap!(i2c.write_read(ADDRESS, &[TEMPERATURE_HOLD], &mut raw));
    let cycles = DWT::cycle_count().wrapping_sub(start);
    let temperature = celsius(check(raw));

    unwrap!(i2c.write_read(ADDRESS, &[HUMIDITY_HOLD], &mut raw));
    let humidity = check(raw) * 125 / 65_536 - 6;
    info!(
        "{} °C, {} % relative humidity, {} cycles",
        temperature, humidity, cycles
    );
    assert!((5..50).contains(&temperature));
    assert!((3..97).contains(&humidity));

    unwrap!(i2c.write(ADDRESS, &[TEMPERATURE_NO_HOLD]));
    let mut busy = 0;
    loop {
        match i2c.read(ADDRESS, &mut raw) {
            Ok(()) => break,
            Err(error) => {
                assert_eq!(
                    error,
                    Error::NoAcknowledge(NoAcknowledgeSource::Address),
                    "after {}",
                    busy
                );
                busy += 1;
            }
        }
    }
    assert!(busy > 10);
    assert!(celsius(check(raw)).abs_diff(temperature) <= 1);
}

/// Requests which fail, each followed by one which must work
pub fn check_errors(i2c: &mut impl I2c<Error = Error>) {
    const ABSENT: u8 = ADDRESS + 1;
    const NO_DEVICE: Result<(), Error> = Err(Error::NoAcknowledge(NoAcknowledgeSource::Address));

    let mut read = [0; 3];
    for i in 0.. {
        let result = match i {
            0 => i2c.write(ABSENT, &[]),
            1 => i2c.write(ABSENT, &[1, 2, 3]),
            2 => i2c.read(ABSENT, &mut read),
            3 => i2c.write_read(ABSENT, &[1], &mut read),
            _ => break,
        };
        assert_eq!(result, NO_DEVICE, "request {}", i);
        check_alive(i2c);
    }

    assert_eq!(i2c.read(ADDRESS, &mut []), Err(Error::EmptyRead));
    assert_eq!(
        i2c.write_read(ADDRESS, &[READ_USER], &mut []),
        Err(Error::EmptyRead)
    );
    assert_eq!(
        i2c.write(ADDRESS << 1, &[READ_USER]),
        Err(Error::AddressOutOfRange)
    );
    check_alive(i2c);
}

/// The smallest requests which the sensor answers
pub fn check_alive(i2c: &mut impl I2c<Error = Error>) {
    unwrap!(i2c.transaction(ADDRESS, &mut []));
    unwrap!(i2c.write(ADDRESS, &[]));
    let mut user = [0];
    unwrap!(i2c.write_read(ADDRESS, &[READ_USER], &mut user));
    check_user(user);
}

/// A measurement which takes longer than the timeout of `i2c`, which is 2 ms
pub fn check_timeout(i2c: &mut impl I2c<Error = Error>, core_clock: u32) {
    let start = DWT::cycle_count();
    let mut raw = [0; 2];
    assert_eq!(
        i2c.write_read(ADDRESS, &[TEMPERATURE_HOLD], &mut raw),
        Err(Error::Timeout)
    );
    let us = || DWT::cycle_count().wrapping_sub(start) / (core_clock / 1_000_000);
    let elapsed = us();
    info!("timeout after {} us", elapsed);
    // It can be twice as long
    assert!((2_000..6_000).contains(&elapsed));

    // The sensor still holds the lines low. As soon as it doesn't, the driver frees the bus.
    let mut user = [0];
    while let Err(error) = i2c.write_read(ADDRESS, &[READ_USER], &mut user) {
        assert_eq!(error, Error::Bus);
        assert!(us() < 20_000);
    }
    info!("works again after {} us", us());
    check_user(user);
}
