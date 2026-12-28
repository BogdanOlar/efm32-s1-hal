//! Tests of what the HAL derives from the part number

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::assert_eq;

    #[init]
    fn init() {
        testsuite::init();
    }

    /// The `memory.x` of the HAL has the RAM size which the chip reports
    #[test]
    fn ram_size() {
        extern "C" {
            /// From the linker script of `cortex-m-rt`
            static _ram_end: u8;
        }
        const RAM: usize = 0x2000_0000;
        /// `DEVINFO_MSIZE`, with the size of the RAM in KB in the upper half (RM of the
        /// EFM32PG1B: 4.7.8). The PAC doesn't have it.
        const MSIZE: *const u32 = 0x0FE0_81F8 as _;

        let size = &raw const _ram_end as usize - RAM;
        // SAFETY: a register without side effects
        let msize = unsafe { MSIZE.read_volatile() };
        assert_eq!(size, (msize >> 16) as usize * 1024);
    }
}
