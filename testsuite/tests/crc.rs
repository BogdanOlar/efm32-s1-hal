//! CRC driver tests, against the `crc` crate

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::assert_eq;
    use efm32_s1_hal::crc::{Algorithm, CrcDriver};

    /// Pairs of the same algorithm from the `crc` crate and from the HAL, and its name
    macro_rules! algorithms {
        ($($name:ident,)*) => {
            [$((&crc::$name, &efm32_s1_hal::crc::algos::$name, stringify!($name))),*]
        };
    }

    #[init]
    fn init() -> CrcDriver {
        CrcDriver::new(testsuite::init().Gpcrc)
    }

    /// The algorithms of the HAL, and the ones converted from the `crc` crate
    #[test]
    fn crc16(mut driver: CrcDriver) {
        for (lib_algo, hal_algo, name) in CRC16_ALGOS {
            let expected = crc::Crc::<u16>::new(lib_algo);
            for algo in [hal_algo, &Algorithm::from(*lib_algo)] {
                let crc = driver.into_algo_16(algo);
                for data in TEST_DATA {
                    crc.update(data.as_bytes());
                    let expected = expected.checksum(data.as_bytes());
                    assert_eq!(crc.finalize(), expected, "{} of '{}'", name, data);
                }
                driver = crc.release();
            }
        }
    }

    #[test]
    fn crc32(mut driver: CrcDriver) {
        for (lib_algo, hal_algo, name) in CRC32_ALGOS {
            let expected = crc::Crc::<u32>::new(lib_algo);
            let crc = driver.into_algo_32(hal_algo);
            for data in TEST_DATA {
                crc.update(data.as_bytes());
                let expected = expected.checksum(data.as_bytes());
                assert_eq!(crc.finalize(), expected, "{} of '{}'", name, data);
            }
            driver = crc.release();
        }
    }

    /// Same CRC should be calculated even if this is done in multiple calls to `update()`
    #[test]
    fn split_blocking(driver: CrcDriver) {
        let data = "123456789".as_bytes();

        // CRC-16
        let crc_algo = driver.into_algo_16(&efm32_s1_hal::crc::algos::CRC_16_ARC);
        crc_algo.update(&data[..data.len() / 2]);
        crc_algo.update(&data[data.len() / 2..]);
        let crc = crc_algo.finalize();
        assert_eq!(crc, 0xbb3d);

        let driver = crc_algo.release();

        // CRC-32
        let crc_algo = driver.into_algo_32(&efm32_s1_hal::crc::algos::CRC_32_CKSUM);
        for b in data {
            crc_algo.update(&[*b]);
        }
        let crc = crc_algo.finalize();
        assert_eq!(crc, 0x765e7680);
    }

    /// Data width mixing
    #[test]
    fn data_width_blocking(driver: CrcDriver) {
        let crc_algo = driver.into_algo_16(&efm32_s1_hal::crc::algos::CRC_16_ARC);

        // 10 byte u8 array containing ASCII codes: '0' is `0x30`, '1' is `0x31`, '2' is `0x32`, etc.
        let data1_u8: &[u8] = "0123456789".as_bytes();

        crc_algo.update(data1_u8);
        let crc_u8 = crc_algo.finalize();

        // `data1_u8` is essentially "Big Endian" byte order, so we need to account for that to get the same CRC
        let data2_u32: [u32; 2] = [0x30313233u32.to_be(), 0x34353637u32.to_be()];
        let data2_u16: u16 = 0x3839u16.to_be();

        crc_algo.update(&data2_u32);
        crc_algo.update(&[data2_u16]);
        let crc_mixed = crc_algo.finalize();

        assert_eq!(crc_u8, crc_mixed);
    }

    const TEST_DATA: &[&str] = &[
        "",
        "1",
        "1234",
        "123456789",
        "0123456789ABCDE",
        "01234567890ABCDEFGHIJK",
        "01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK01234567890ABCDEFGHIJK",
    ];

    #[rustfmt::skip]
    const CRC16_ALGOS: [(&crc::Algorithm<u16>, &Algorithm<u16>, &str); 31] = algorithms!(
        CRC_16_ARC, CRC_16_CDMA2000, CRC_16_CMS, CRC_16_DDS_110, CRC_16_DECT_R, CRC_16_DECT_X,
        CRC_16_DNP, CRC_16_EN_13757, CRC_16_GENIBUS, CRC_16_GSM, CRC_16_IBM_3740, CRC_16_IBM_SDLC,
        CRC_16_ISO_IEC_14443_3_A, CRC_16_KERMIT, CRC_16_LJ1200, CRC_16_M17, CRC_16_MAXIM_DOW,
        CRC_16_MCRF4XX, CRC_16_MODBUS, CRC_16_NRSC_5, CRC_16_OPENSAFETY_A, CRC_16_OPENSAFETY_B,
        CRC_16_PROFIBUS, CRC_16_RIELLO, CRC_16_SPI_FUJITSU, CRC_16_T10_DIF, CRC_16_TELEDISK,
        CRC_16_TMS37157, CRC_16_UMTS, CRC_16_USB, CRC_16_XMODEM,
    );

    #[rustfmt::skip]
    const CRC32_ALGOS: [(&crc::Algorithm<u32>, &Algorithm<u32>, &str); 5] = algorithms!(
        CRC_32_BZIP2, CRC_32_CKSUM, CRC_32_ISO_HDLC, CRC_32_JAMCRC, CRC_32_MPEG_2,
    );
}
