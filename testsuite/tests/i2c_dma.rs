//! Tests of the I2C driver with DMA, while the DMA is busy with another channel
//!
//! A channel of the driver is served late while one with a higher priority copies memory. The I2C then holds the bus and
//! waits. Nothing may get lost by that: the device gets each byte of a write, the driver notices a byte which wasn't
//! acknowledged, and the caller gets each byte of a read once, with as many of them on the bus as it asked for.
//!
//! The device is the I2C slave of `testsuite::i2c`, on the pins of the driver, as in `i2c.rs`, which has the other tests of
//! this driver. It logs what's on the bus. Each transfer is followed by a short write without the DMA, which shows what the
//! first one has left behind: a byte which stays in the TX buffer becomes the address of the next transfer.
//!
//! Not with the feature `profile`: the profiler makes the interrupts of the driver too slow for this device.

#![no_std]
#![no_main]

#[cfg(not(feature = "profile"))]
use efm32_s1_hal::pac::interrupt;

#[cfg(not(feature = "profile"))]
#[interrupt]
fn GPIO_EVEN() {
    // SAFETY: this is one of the GPIO interrupts
    unsafe { testsuite::i2c::on_edge() };
}

#[cfg(not(feature = "profile"))]
#[interrupt]
fn GPIO_ODD() {
    // SAFETY: this is one of the GPIO interrupts
    unsafe { testsuite::i2c::on_edge() };
}

#[cfg(not(feature = "profile"))]
efm32_s1_hal::bind_interrupts!(struct Irqs {
    #[cfg(feature = "efm32pg1b")]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(feature = "efm32gg11b")]
    I2C1 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    LDMA => efm32_s1_hal::dma::InterruptHandler;
});

// Without a test, nothing else would link the testsuite, which has the logger and the panic handler
#[cfg(feature = "profile")]
use testsuite as _;

#[cfg(feature = "profile")]
#[embedded_test::tests]
mod tests {}

#[cfg(not(feature = "profile"))]
#[embedded_test::tests]
mod tests {
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap, warn, Format};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu, HfPerClockPrescaler},
        dma::{
            descriptor::{Addr, BlockSize, Descriptor, TransferDescriptor, UnitSize},
            list::{FinMode, List},
            Channel, Dma,
        },
        i2c::Error,
        interrupt::{
            typelevel::{Interrupt, LDMA, LETIMER0},
            Priority,
        },
        pac, peripherals, Peripherals,
    };
    use embedded_hal_async::i2c::I2c;
    use testsuite::{
        block::{block_on, block_on_with, polls, wake},
        chip,
        i2c::{self, Event, Fault, Slave},
        peri,
        pin::PinId,
    };

    type DmaI2c = efm32_s1_hal::i2c::dma::I2c<'static, chip::I2c>;

    /// Bytes of each transfer: the fewest which the driver gives to the DMA
    const LENGTH: usize = 8;
    const DATA: [u8; LENGTH] = [0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37];
    /// Bytes of the read after a write, which is too short for the DMA
    const SHORT: usize = 3;
    /// Events of a transfer which are compared: more than the longest one has
    const EVENTS: usize = 16;
    /// Wrong transfers of each kind which are logged
    const EXAMPLES: u32 = 4;

    /// Divider of the peripheral clock for the tests which hold a DMA channel back when it has a few bytes left. With the
    /// fastest clock at which the device keeps up, the device leaves the test a tenth of the CPU: the test first got to
    /// look at the channel after 40 % of a transfer, at most two bytes before it had to act, and for a read none. With
    /// this divider it's before the second byte of the DMA, and then more than 1000 times in a transfer (measured on both
    /// kits, at 19 MHz and with their crystals).
    const SLOW: u16 = 4;

    /// Bytes for the transfers in the memory, at an address which is a multiple of 4
    const MEMORY: usize = 16_384;
    #[repr(align(4))]
    struct Aligned([u8; MEMORY]);

    struct State {
        p: Peripherals,
        clocks: Clocks,
        /// SCL and SDA
        pins: [PinId; 2],
    }

    #[init]
    fn init() -> State {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        // The slave has the highest priority
        chip::I2cInterrupt::set_priority(Priority::P1);
        LDMA::set_priority(Priority::P1);
        // Nor can it wait for the critical sections of the time driver, which these tests don't use
        LETIMER0::disable();
        State {
            clocks: Cmu::new(p.Cmu).freeze(),
            pins: [PinId::of(&peri!(p, I2C_SCL)), PinId::of(&peri!(p, I2C_SDA))],
            // SAFETY: `Cmu` isn't used again
            p: unsafe { Peripherals::steal() },
        }
    }

    /// Divide the core clock by this for the peripherals from now on, about which the driver doesn't know: the bus gets so
    /// much slower than it thinks
    fn divide_peripheral_clock(divider: u16) {
        let prescaler = unwrap!(HfPerClockPrescaler::try_from_divider(divider).ok());
        // SAFETY: nothing else changes the clocks, and the driver has its timing already
        Cmu::new(unsafe { peripherals::Cmu::steal() }).with_hf_per_clk(prescaler);
    }

    #[derive(Clone, Copy, PartialEq, Eq, Format)]
    enum Kind {
        Write,
        /// With a STOP condition after the write, the I2C is done. This one goes on.
        WriteRead,
        Read,
    }

    /// What a transfer looked like
    #[derive(Clone, Copy, PartialEq, Eq, Format)]
    struct Seen {
        result: Result<(), Error>,
        /// The bytes which were read
        read: [u8; LENGTH],
        /// Number of events on the bus, and the first ones
        count: usize,
        events: [Option<Event>; EVENTS],
    }

    impl Seen {
        fn new(slave: &Slave, result: Result<(), Error>, read: [u8; LENGTH]) -> Self {
            Self {
                result,
                read,
                count: slave.log_len(),
                events: core::array::from_fn(|index| slave.log(index)),
            }
        }
    }

    /// A transfer of `kind` with the DMA, while the device has `fault`. `idle` is called again and again while the driver
    /// waits.
    fn transfer(
        i2c: &mut DmaI2c,
        slave: &Slave,
        kind: Kind,
        fault: Fault,
        idle: impl FnMut(),
    ) -> Seen {
        slave.reset(fault);
        let mut read = [0; LENGTH];
        let result = block_on_with(
            async {
                match kind {
                    Kind::Write => i2c.write(i2c::ADDRESS, &DATA).await,
                    Kind::WriteRead => {
                        i2c.write_read(i2c::ADDRESS, &DATA, &mut read[..SHORT])
                            .await
                    }
                    Kind::Read => i2c.read(i2c::ADDRESS, &mut read).await,
                }
            },
            idle,
        );
        Seen::new(slave, result, read)
    }

    /// The short write after each transfer
    fn short_write(i2c: &mut DmaI2c, slave: &Slave) -> Seen {
        slave.reset(Fault::None);
        let result = block_on(i2c.write(i2c::ADDRESS, &[0x11, 0x22, 0x33]));
        Seen::new(slave, result, [0; LENGTH])
    }

    /// A transfer and the short write after it, as they are without another channel
    fn expected(i2c: &mut DmaI2c, slave: &Slave, kind: Kind, fault: Fault) -> [Seen; 2] {
        // The first transfer of a driver frees the bus
        transfer(i2c, slave, kind, fault, || {});
        let first = transfer(i2c, slave, kind, fault, || {});
        let seen = [first, short_write(i2c, slave)];
        info!("{}, {}: {}", kind, fault, seen);
        seen
    }

    /// How far [`Bench::late`] has come
    #[derive(PartialEq, Eq)]
    enum Stage {
        /// The DMA still has more bytes
        Early,
        /// The requests of the TX channel are held back
        Held,
        /// They pass again
        Released,
    }

    struct Bench {
        i2c: DmaI2c,
        slave: Slave,
        /// Numbers of the TX and the RX channel of the driver
        tx: usize,
        rx: usize,
        /// A channel with a higher priority than the ones of the driver
        copy: Channel<'static>,
        memory: &'static mut [u8; MEMORY],
    }

    fn bench(p: Peripherals, clocks: &Clocks, pins: [PinId; 2]) -> Bench {
        // SAFETY: the driver doesn't use the LDMA
        let dma = Dma::new(unsafe { p.Ldma.clone_unchecked() }, crate::Irqs);
        let (tx, rx) = (dma.ch1.id() as usize, dma.ch2.id() as usize);
        let i2c = efm32_s1_hal::i2c::I2c::new(
            peri!(p, I2C),
            crate::Irqs,
            clocks,
            peri!(p, I2C_SCL),
            peri!(p, I2C_SDA),
            &i2c::short_timeout(),
        )
        .with_dma(dma.ch1, dma.ch2);
        Bench {
            i2c,
            slave: Slave::new(pins, clocks),
            tx,
            rx,
            copy: dma.ch0,
            memory: &mut unwrap!(cortex_m::singleton!(: Aligned = Aligned([0; MEMORY]))).0,
        }
    }

    impl Bench {
        /// A transfer whose TX channel isn't served from the moment on at which the DMA has `left` bytes left to write. When
        /// the I2C has sent all it had and holds the bus, a transfer of `units` words in the memory starts on the channel
        /// with the higher priority, and the TX channel is served when that one ends. Also returns whether it came that far.
        ///
        /// The task is polled all the time while its channel is late, as if something else kept waking it: the driver
        /// itself lets it sleep.
        fn late(&mut self, kind: Kind, fault: Fault, left: u32, units: usize) -> (Seen, bool) {
            let (ldma, i2c) = (pac::LDMA, chip::I2C_REGS);
            let (tx, copy) = (1 << self.tx, 1 << self.copy.id() as u32);
            if units > 0 {
                let (from, to) = self.memory.split_at_mut(MEMORY / 2);
                let descriptor = TransferDescriptor::new(
                    Addr::Absolute(from.as_ptr().addr()),
                    Addr::Absolute(to.as_mut_ptr().addr()),
                    unwrap!(units.try_into()),
                    UnitSize::Word,
                )
                // In one block, so that the TX channel has to wait for all of them
                .with_req_mode_all(true)
                .with_block_size(BlockSize::All);
                // SAFETY: the buffer is static, and the transfer is cancelled before the next one. A software request starts it.
                unsafe { self.copy.raw_transfer(&descriptor, false) };
            }

            let mut stage = Stage::Early;
            let seen = transfer(&mut self.i2c, &self.slave, kind, fault, || match stage {
                Stage::Early => {
                    let is_enabled = ldma.chen().read().0 & tx != 0;
                    let left_now = u32::from(ldma.ch(self.tx).ctrl().read().xfercnt()) + 1;
                    if is_enabled && left_now == left {
                        ldma.reqdis().modify(|w| w.0 |= tx);
                        stage = Stage::Held;
                    }
                }
                Stage::Held => {
                    if i2c.state().read().bushold() && i2c.status().read().txc() {
                        if units > 0 {
                            ldma.swreq().write(|w| w.0 = copy);
                        }
                        ldma.reqdis().modify(|w| w.0 &= !tx);
                        stage = Stage::Released;
                    }
                    wake();
                }
                Stage::Released => wake(),
            });
            ldma.reqdis().modify(|w| w.0 &= !tx);
            self.copy.cancel();
            (seen, stage == Stage::Released)
        }

        /// A transfer whose DMA channel isn't served from the moment on at which it has `left` bytes left to move, until
        /// the I2C has held the bus for `cycles` core clock cycles. Also returns whether it came that far, and how often
        /// the task was polled.
        fn held(&mut self, kind: Kind, left: u32, cycles: u32) -> (Seen, bool, u32) {
            enum Stage {
                /// The DMA still has more bytes
                Early,
                /// The requests of the channel are held back
                Late,
                /// The I2C holds the bus, since this time
                Held(u32),
                /// The requests pass again
                Released,
            }

            let (ldma, i2c) = (pac::LDMA, chip::I2C_REGS);
            let channel = match kind {
                Kind::Read => self.rx,
                Kind::Write | Kind::WriteRead => self.tx,
            };
            let mask = 1 << channel;
            let mut stage = Stage::Early;
            polls();
            let seen = transfer(
                &mut self.i2c,
                &self.slave,
                kind,
                Fault::None,
                || match stage {
                    Stage::Early => {
                        let is_enabled = ldma.chen().read().0 & mask != 0;
                        let left_now = u32::from(ldma.ch(channel).ctrl().read().xfercnt()) + 1;
                        if is_enabled && left_now == left {
                            ldma.reqdis().modify(|w| w.0 |= mask);
                            stage = Stage::Late;
                        }
                    }
                    Stage::Late => {
                        if i2c.state().read().bushold() {
                            stage = Stage::Held(DWT::cycle_count());
                        }
                    }
                    Stage::Held(since) => {
                        if DWT::cycle_count().wrapping_sub(since) >= cycles {
                            ldma.reqdis().modify(|w| w.0 &= !mask);
                            stage = Stage::Released;
                        }
                    }
                    Stage::Released => {}
                },
            );
            ldma.reqdis().modify(|w| w.0 &= !mask);
            (seen, matches!(stage, Stage::Released), polls())
        }

        /// A write whose TX channel isn't served from the start: the I2C sends the address, and then holds the bus with an
        /// empty TX buffer. The channel is served `cycles` core clock cycles later. Also returns whether the DMA still had
        /// all the bytes then.
        fn late_from_the_start(&mut self, cycles: u32) -> (Seen, bool) {
            let (ldma, i2c) = (pac::LDMA, chip::I2C_REGS);
            let tx = 1 << self.tx;
            ldma.reqdis().modify(|w| w.0 |= tx);
            let (mut is_released, mut was_late) = (false, false);
            let seen = transfer(&mut self.i2c, &self.slave, Kind::Write, Fault::None, || {
                if !is_released && i2c.state().read().bushold() {
                    let left = u32::from(ldma.ch(self.tx).ctrl().read().xfercnt()) + 1;
                    was_late = left == LENGTH as u32;
                    cortex_m::asm::delay(cycles);
                    ldma.reqdis().modify(|w| w.0 &= !tx);
                    is_released = true;
                }
            });
            ldma.reqdis().modify(|w| w.0 &= !tx);
            (seen, was_late)
        }
    }

    /// The TX channel isn't served while the I2C sends the last bytes of a write, and is served again at any moment of the
    /// driver's work: its task is polled all the time then.
    ///
    /// Before the driver asked the DMA first and read the registers of the I2C afterwards, it ended one write in ten too
    /// early. The last byte stayed in the TX buffer, or its missing acknowledge wasn't noticed.
    #[test]
    #[timeout(30)]
    fn write_with_a_late_channel(State { p, clocks, pins }: State) {
        /// Most words of the transfer in the memory, and the step between two lengths of it: it then ends at moments which
        /// are about 20 cycles apart, for several rounds of the task
        const UNITS: usize = 2_040;
        const STEP: usize = 8;

        let mut bench = bench(p, &clocks, pins);
        divide_peripheral_clock(SLOW);
        let mut all_wrong = 0;
        // With at most two bytes left, the DMA writes its last one while the I2C still holds the bus: the empty TX buffer
        // takes them at once
        for (kind, fault, left) in [
            (Kind::Write, Fault::None, 2),
            (Kind::Write, Fault::NoAcknowledge(LENGTH), 1),
            (Kind::WriteRead, Fault::NoAcknowledge(LENGTH), 2),
        ] {
            let expected = expected(&mut bench.i2c, &bench.slave, kind, fault);
            let (mut count, mut wrong, mut not_late) = (0, 0, 0);
            for units in (0..=UNITS).step_by(STEP) {
                let (first, was_late) = bench.late(kind, fault, left, units);
                let seen = [first, short_write(&mut bench.i2c, &bench.slave)];
                count += 1;
                not_late += u32::from(!was_late);
                if seen != expected {
                    wrong += 1;
                    if wrong <= EXAMPLES {
                        warn!("{} words: {}", units, seen);
                    }
                }
            }
            info!(
                "{}, {}, late with {} bytes left: {} of {} transfers were wrong, {} were not late",
                kind, fault, left, wrong, count, not_late
            );
            all_wrong += wrong + not_late;
        }
        assert_eq!(all_wrong, 0);
    }

    /// The TX channel isn't served from the start of a write, until the I2C has sent the address and holds the bus. The DMA
    /// then finds the TX buffer and the shift register empty, and has more bytes than they take. With a faster and with
    /// slower peripheral clocks, about which the driver doesn't know.
    ///
    /// When the DMA answered each single request of the I2C, it wrote a fourth byte at once if the peripheral clock was a
    /// third of the core clock, in more than half of the writes on both kits. That byte was lost, and the write ended
    /// without an error.
    #[test]
    #[timeout(30)]
    fn write_with_a_channel_which_starts_late(State { p, clocks, pins }: State) {
        /// For how many core clock cycles the I2C holds the bus before the channel is served: the DMA then starts at
        /// other moments of the peripheral clock
        const HELD: [u32; 5] = [0, 100, 301, 1_003, 5_007];
        /// Writes for each of them
        const ROUNDS: u32 = 4;
        /// The slowest peripheral clock is the core clock divided by this
        const SLOWEST: u16 = 4;

        let mut bench = bench(p, &clocks, pins);
        let mut all_wrong = 0;
        // The fastest one with which the device keeps up
        for divider in bench.slave.slowdown()..=SLOWEST {
            divide_peripheral_clock(divider);
            let expected = expected(&mut bench.i2c, &bench.slave, Kind::Write, Fault::None);
            let (mut count, mut wrong, mut not_late) = (0, 0, 0);
            for cycles in HELD {
                for _ in 0..ROUNDS {
                    let (first, was_late) = bench.late_from_the_start(cycles);
                    let seen = [first, short_write(&mut bench.i2c, &bench.slave)];
                    count += 1;
                    not_late += u32::from(!was_late);
                    if seen != expected {
                        wrong += 1;
                        if wrong <= EXAMPLES {
                            warn!("held for {} cycles: {}", cycles, seen);
                        }
                    }
                }
            }
            info!(
                "Peripheral clock 1/{}: {} of {} writes were wrong, {} were not late",
                divider, wrong, count, not_late
            );
            all_wrong += wrong + not_late;
        }
        assert_eq!(all_wrong, 0);
    }

    /// A byte which the TX buffer has no room for is lost, and the I2C only sets a flag (`TXOF`). Nothing in the driver
    /// writes such a byte any more, so the test does. The write has to fail then, and the next one works.
    ///
    /// When the driver didn't look at the flag, such a write returned `Ok`, although the device got other bytes.
    #[test]
    #[timeout(10)]
    fn byte_without_room(State { p, clocks, pins }: State) {
        /// More than the TX buffer and the shift register take together
        const BYTES: u8 = 4;

        let Bench { mut i2c, slave, .. } = bench(p, &clocks, pins);
        // So that the test gets its turn before the end of the write
        divide_peripheral_clock(SLOW);
        let expected = expected(&mut i2c, &slave, Kind::Write, Fault::None);
        let regs = chip::I2C_REGS;
        for _ in 0..4 {
            let mut is_lost = false;
            let seen = transfer(&mut i2c, &slave, Kind::Write, Fault::None, || {
                if !is_lost {
                    for byte in 0..BYTES {
                        regs.txdata().write(|w| w.set_txdata(byte));
                    }
                    is_lost = regs.if_().read().txof();
                }
            });
            assert!(is_lost);
            assert_eq!(seen.result, Err(Error::Overrun));

            assert_eq!(short_write(&mut i2c, &slave).result, Ok(()));
            let again = transfer(&mut i2c, &slave, Kind::Write, Fault::None, || {});
            assert!(again == expected[0], "after a failed write: {}", again);
        }
    }

    /// The task sleeps while the I2C holds the bus for a channel which is served late, and the transfer goes on afterwards
    ///
    /// A transfer keeps the chip in EM1 under the name of the I2C, and while a channel moves its bytes, under the one of
    /// that channel too
    #[test]
    #[timeout(10)]
    fn channels_keep_the_chip_in_em1(State { p, clocks, pins }: State) {
        use efm32_s1_hal::emu::{blockers, Blocker};

        let Bench {
            mut i2c,
            slave,
            tx,
            rx,
            ..
        } = bench(p, &clocks, pins);
        divide_peripheral_clock(SLOW);
        for (kind, channel) in [(Kind::Write, tx), (Kind::Read, rx)] {
            let expected = expected(&mut i2c, &slave, kind, Fault::None);
            // How often the I2C was there alone, with its channel, and anything else
            let (mut alone, mut with_channel, mut other) = (0, 0, 0);
            let seen = transfer(&mut i2c, &slave, kind, Fault::None, || {
                let mut all = blockers();
                match (all.next(), all.next(), all.next()) {
                    (Some(Blocker::I2c(_)), None, _) => alone += 1,
                    (Some(Blocker::Dma(number)), Some(Blocker::I2c(_)), None)
                        if number as usize == channel =>
                    {
                        with_channel += 1
                    }
                    _ => other += 1,
                }
            });
            info!(
                "{}: the I2C alone {} times, with its channel {}, something else {}",
                kind, alone, with_channel, other
            );
            assert!(seen == expected[0], "{}", seen);
            assert!(alone > 0 && with_channel > 0 && other == 0);
            assert!(blockers().is_empty());
        }
    }

    /// The interrupt flag of the bus hold is set again at once as long as the bus is held, so that the task was polled
    /// without a pause when it waited for that interrupt.
    #[test]
    #[timeout(10)]
    fn sleeps_while_a_channel_is_late(State { p, clocks, pins }: State) {
        /// How long the channel is late: 2 ms, in which the task was polled about 50 times before
        const LATE_US: u32 = 2_000;

        let mut bench = bench(p, &clocks, pins);
        divide_peripheral_clock(SLOW);
        let cycles = clocks.hf_core_clk() / 1_000_000 * LATE_US;
        // The polls of `dma_wakes` in `i2c.rs`, and two more
        for (kind, left, limit) in [(Kind::Write, 3, 6), (Kind::Read, 3, 8)] {
            let expected = expected(&mut bench.i2c, &bench.slave, kind, Fault::None);
            for _ in 0..4 {
                let (first, was_late, polls) = bench.held(kind, left, cycles);
                let seen = [first, short_write(&mut bench.i2c, &bench.slave)];
                info!("{}: {} polls", kind, polls);
                assert!(was_late);
                assert!(seen == expected, "{}", seen);
                assert!(polls <= limit);
            }
        }
    }

    /// A copy starts on a channel with a higher priority, at any moment of a transfer. It lasts for a few bytes on the bus,
    /// in which neither channel of the driver is served.
    ///
    /// A read may fail with `Error::Overrun` if the copy ends in the very cycle in which a byte arrives (errata I2C_E207), which
    /// is rare. The transfers after it work again.
    #[test]
    #[timeout(60)]
    fn while_the_dma_copies(State { p, clocks, pins }: State) {
        /// Bytes which each descriptor of the copy moves, one by one, and the most descriptors
        const PART: usize = Descriptor::MAX_TRANSFER_UNITS;
        const PARTS: usize = 40;
        /// The copy lasts as long as so many bytes on the bus
        const BYTES: u32 = 6;
        /// Starts of the copy for each byte on the bus, and rounds, which start it a little later each time
        const STARTS: u32 = 8;
        const ROUNDS: u32 = 3;

        let Bench {
            mut i2c,
            slave,
            mut copy,
            memory,
            ..
        } = bench(p, &clocks, pins);
        // The bus at an eighth of its speed, about which the driver doesn't know: the low period of SCL then takes 40 us.
        // The device has to hold SCL within it, for which it needs up to 21 us while the DMA copies, since that leaves the
        // CPU little of the bus, and 9 us otherwise (measured on both kits at 19 MHz, where it takes the longest).
        divide_peripheral_clock(8);

        // The copy moves the same bytes again and again, with the settings of `Channel::memory_transfer`. That one would
        // need more memory than a small chip has to last this long.
        let (from, to) = memory.split_at_mut(PART);
        for (index, byte) in from.iter_mut().enumerate() {
            *byte = i2c::pattern(index);
        }
        let part = TransferDescriptor::new(
            Addr::Absolute(from.as_ptr().addr()),
            Addr::Absolute(to.as_mut_ptr().addr()),
            unwrap!(PART.try_into()),
            UnitSize::Byte,
        )
        .with_struct_req(true)
        .with_req_mode_all(true)
        .with_block_size(BlockSize::Unit32);
        let mut list = [Descriptor::default(); PARTS - 1];
        // How long one descriptor takes
        let before = DWT::cycle_count();
        // SAFETY: the memory is static, and the transfer is cancelled before the next one
        unsafe { copy.raw_transfer(&part, true) };
        while !copy.done() {}
        let part_cycles = DWT::cycle_count().wrapping_sub(before);
        copy.cancel();
        assert!(to[..PART] == *from);
        to[..PART].fill(0);

        let mut all_wrong = 0;
        for (kind, fault) in [
            (Kind::Write, Fault::None),
            (Kind::Write, Fault::NoAcknowledge(LENGTH)),
            (Kind::Read, Fault::None),
        ] {
            let expected = expected(&mut i2c, &slave, kind, fault);
            let mut span = None;
            transfer(&mut i2c, &slave, kind, fault, || {
                let now = DWT::cycle_count();
                span = Some((span.map_or(now, |(first, _)| first), now));
            });
            let (first, last) = unwrap!(span);
            // The address comes first
            let byte = last.wrapping_sub(first) / (LENGTH as u32 + 1);

            let parts = ((BYTES * byte).div_ceil(part_cycles) as usize).clamp(1, PARTS);
            let mut linked = List::new(&mut list[..parts - 1]);
            for _ in 1..parts {
                unwrap!(linked.push_transfer_linked(part));
            }
            let whole = linked.into_transfer_descriptor(part, FinMode::None);

            let (mut count, mut wrong, mut collisions) = (0, 0, 0);
            for step in 0..(LENGTH as u32 + 2) * STARTS * ROUNDS {
                let delay = step * byte / (STARTS * ROUNDS);
                let (mut start, mut copying) = (None, false);
                let first = transfer(&mut i2c, &slave, kind, fault, || {
                    let now = DWT::cycle_count();
                    if !copying && now.wrapping_sub(*start.get_or_insert(now)) >= delay {
                        // SAFETY: the memory is static, the descriptors are used for nothing else meanwhile, and the
                        // transfer is cancelled before the next one
                        unsafe { copy.raw_transfer(&whole, true) };
                        copying = true;
                    }
                });
                // The transfer can be over before the copy
                while copying && !copy.done() {}
                copy.cancel();
                let seen = [first, short_write(&mut i2c, &slave)];
                count += 1;

                let collision = Err(Error::Overrun);
                if kind == Kind::Read && first.result == collision {
                    collisions += 1;
                    assert_eq!(seen[1].result, Ok(()));
                    let again = transfer(&mut i2c, &slave, kind, fault, || {});
                    assert!(again == expected[0], "after a failed read: {}", again);
                } else if seen != expected {
                    wrong += 1;
                    if wrong <= EXAMPLES {
                        warn!("copy after {} / {} bytes: {}", step, STARTS * ROUNDS, seen);
                    }
                }
            }
            info!(
                "{}, {}, with a copy of {} bytes: {} of {} transfers were wrong, and {} reads failed. A byte takes {} cycles",
                kind,
                fault,
                parts * PART,
                wrong,
                count,
                collisions,
                byte
            );
            all_wrong += wrong;
        }
        assert!(to[..PART] == *from);
        assert_eq!(all_wrong, 0);
    }
}
