//! CRC driver tests, against the `crc` crate

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        crc::{
            algos::{self, lib_compat::WidthError},
            Algorithm, Crc,
        },
        pac::CMU,
        Peripherals,
    };

    /// Pairs of the same algorithm from the `crc` crate and from the HAL, and its name
    macro_rules! algorithms {
        ($($name:ident,)*) => {
            [$((&crc::$name, &efm32_s1_hal::crc::algos::$name, stringify!($name))),*]
        };
    }

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    /// The algorithms of the HAL, and the ones converted from the `crc` crate
    #[test]
    fn crc16(p: Peripherals) {
        let mut crc = Crc::new(p.Gpcrc, &algos::CRC_16_ARC);
        for (lib_algo, hal_algo, name) in CRC16_ALGOS {
            let expected = crc::Crc::<u16>::new(lib_algo);
            for algo in [hal_algo, &unwrap!(Algorithm::try_from(*lib_algo).ok())] {
                crc.set_algorithm(algo);
                for data in TEST_DATA {
                    crc.update(data.as_bytes());
                    let expected = expected.checksum(data.as_bytes());
                    assert_eq!(crc.finalize(), expected, "{} of '{}'", name, data);
                }
            }
        }
    }

    #[test]
    fn crc32(p: Peripherals) {
        let mut crc = Crc::new(p.Gpcrc, &algos::CRC_32_CKSUM);
        for (lib_algo, hal_algo, name) in CRC32_ALGOS {
            let expected = crc::Crc::<u32>::new(lib_algo);
            crc.set_algorithm(hal_algo);
            for data in TEST_DATA {
                crc.update(data.as_bytes());
                let expected = expected.checksum(data.as_bytes());
                assert_eq!(crc.finalize(), expected, "{} of '{}'", name, data);
            }
        }
    }

    /// Algorithms which the catalogue doesn't have: ones which reflect only the input or only the output, and polynomials
    /// without the term 1, which the manual rules out (RM 24.3.1)
    #[test]
    fn other_algorithms(mut p: Peripherals) {
        const fn lib16(
            poly: u16,
            init: u16,
            xorout: u16,
            refin: bool,
            refout: bool,
        ) -> crc::Algorithm<u16> {
            crc::Algorithm {
                width: 16,
                poly,
                init,
                refin,
                refout,
                xorout,
                check: 0,
                residue: 0,
            }
        }
        const fn lib32(init: u32, xorout: u32, refin: bool, refout: bool) -> crc::Algorithm<u32> {
            crc::Algorithm {
                width: 32,
                poly: 0x04C1_1DB7,
                init,
                refin,
                refout,
                xorout,
                check: 0,
                residue: 0,
            }
        }
        // The `crc` crate takes them for `'static`
        static LIB16: [crc::Algorithm<u16>; 4] = [
            lib16(0x1021, 0xFFFF, 0x0000, true, false),
            lib16(0x8005, 0x0000, 0xFFFF, false, true),
            lib16(0x8004, 0x0000, 0x0000, false, false),
            lib16(0x1020, 0xFFFF, 0x0000, true, true),
        ];
        static LIB32: [crc::Algorithm<u32>; 2] = [
            lib32(0xFFFF_FFFF, 0x0000_0000, true, false),
            lib32(0x0000_0000, 0xFFFF_FFFF, false, true),
        ];

        let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_16_ARC);
        for lib in &LIB16 {
            let expected = crc::Crc::<u16>::new(lib);
            crc.set_algorithm(&Algorithm::<u16>::new(
                lib.poly, lib.init, lib.xorout, lib.refin, lib.refout,
            ));
            for data in TEST_DATA {
                crc.update(data.as_bytes());
                let expected = expected.checksum(data.as_bytes());
                assert_eq!(
                    crc.finalize(),
                    expected,
                    "{:#x}, {}, {} of '{}'",
                    lib.poly,
                    lib.refin,
                    lib.refout,
                    data
                );
            }
        }
        drop(crc);

        let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_32_CKSUM);
        for lib in &LIB32 {
            let expected = crc::Crc::<u32>::new(lib);
            crc.set_algorithm(&Algorithm::<u32>::new(
                lib.init, lib.xorout, lib.refin, lib.refout,
            ));
            for data in TEST_DATA {
                crc.update(data.as_bytes());
                let expected = expected.checksum(data.as_bytes());
                assert_eq!(
                    crc.finalize(),
                    expected,
                    "{}, {} of '{}'",
                    lib.refin,
                    lib.refout,
                    data
                );
            }
        }
    }

    /// The CRC is the same if the data comes in several calls of `update()`, also after an unfinished calculation with
    /// another algorithm
    #[test]
    fn split(mut p: Peripherals) {
        let data = "123456789".as_bytes();

        let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_16_MODBUS);
        crc.update(data);
        crc.set_algorithm(&algos::CRC_16_ARC);
        crc.update(&data[..data.len() / 2]);
        crc.update(&data[data.len() / 2..]);
        assert_eq!(crc.finalize(), 0xbb3d);
        drop(crc);

        let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_32_CKSUM);
        for b in data {
            crc.update(&[*b]);
        }
        assert_eq!(crc.finalize(), 0x765e7680);
    }

    /// Words of more than one byte, as bytes
    #[test]
    fn words(p: Peripherals) {
        let mut crc = Crc::new(p.Gpcrc, &algos::CRC_16_ARC);
        // ASCII codes: '0' is `0x30`, '1' is `0x31`, etc.
        crc.update("0123456789".as_bytes());
        let expected = crc.finalize();

        crc.update(&0x30313233u32.to_be_bytes());
        crc.update(&0x37363534u32.to_le_bytes());
        crc.update(&0x3839u16.to_be_bytes());
        assert_eq!(crc.finalize(), expected);
    }

    /// The `crc` crate has algorithms of less than 16 bits with the same type, which the GPCRC can't calculate
    #[test]
    fn narrow_algorithms(_p: Peripherals) {
        for algo in [crc::CRC_10_ATM, crc::CRC_12_DECT, crc::CRC_15_CAN] {
            assert_eq!(Algorithm::try_from(algo).err(), Some(WidthError));
        }
    }

    /// A dropped driver turns the GPCRC off, and gives the peripheral back
    #[test]
    fn drop_and_new(mut p: Peripherals) {
        for _ in 0..2 {
            assert!(!CMU.hfbusclken0().read().gpcrc());
            let mut crc = Crc::new(p.Gpcrc.reborrow(), &algos::CRC_16_ARC);
            assert!(CMU.hfbusclken0().read().gpcrc());
            crc.update(b"123456789");
            assert_eq!(crc.finalize(), 0xbb3d);
        }
        assert!(!CMU.hfbusclken0().read().gpcrc());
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
