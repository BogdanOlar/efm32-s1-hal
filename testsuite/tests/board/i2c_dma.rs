//! Tests of the I2C driver with DMA and the Si7021 sensor of the board, while the DMA is busy with another channel
//!
//! The RX channel of the driver is served late while a channel with a higher priority copies memory. The I2C then holds the
//! bus and waits. The caller still gets each byte once, and the sensor sends as many bytes as were read. A copy on a channel
//! with a lower priority doesn't keep the RX channel waiting.
//!
//! `tests/i2c_dma.rs` has the tests of this kind which only need the chip. Their device is a program, which needs a slow bus
//! while the DMA copies. With the sensor, these ones run at 100 and at 400 kHz.
//!
//! A timer counts the pulses of SCL through a PRS channel, 9 for each byte: that tells what was on the bus, whatever the CPU
//! is busy with.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    #[cfg(feature = "slstk3401a")]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::board::SensorI2c>;
    #[cfg(feature = "slstk3701a")]
    I2C2 => efm32_s1_hal::i2c::InterruptHandler<testsuite::board::SensorI2c>;
    LDMA => efm32_s1_hal::dma::InterruptHandler;
    TIMER1 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer1>;
});

#[embedded_test::tests]
mod tests {
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, info, unwrap, warn, Format};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu},
        dma::{
            self,
            transfer::{ChannelTransfer, MemoryTransferParams},
            Channel, Dma,
        },
        gpio::{exti, Output},
        i2c::{Config, Error, Speed},
        peripherals,
        prs::{ChSource, Prs},
        timer::{self, CaptureEdge, ChannelConfig, ChannelInput, ClockSource, Timer},
        Peripherals,
    };
    use testsuite::{
        block::block_on_with,
        board::{si7021, SensorI2c},
        pin::PinId,
        sensor,
    };

    type DmaI2c = efm32_s1_hal::i2c::dma::I2c<'static, SensorI2c>;
    type Counter = Timer<'static, peripherals::Timer1>;

    /// Bytes of each read: the first part of the sensor's identification. The DMA takes the first ones of them.
    const LENGTH: usize = 8;
    /// The command for that
    const COMMAND: [u8; 2] = [0xFA, 0x0F];
    /// Rising edges of SCL in the transfer: 9 for each byte and for each of the two addresses, and one each for the second
    /// START condition and for the STOP condition
    const PULSES: u16 = 9 * (COMMAND.len() + LENGTH + 2) as u16 + 2;
    /// Speeds which the sensor supports
    const SPEEDS: [Speed; 2] = [Speed::Standard, Speed::Fast];
    /// Wrong reads of each kind which are logged
    const EXAMPLES: u32 = 4;

    /// Bytes which the DMA copies, at an address which is a multiple of 4
    const COPY: usize = 8_192;
    #[repr(align(4))]
    struct Aligned([u8; COPY]);
    static SOURCE: Aligned = Aligned([0x5A; COPY]);

    struct State {
        p: Peripherals,
        clocks: Clocks,
        /// Powers the sensor
        _enable: Output<'static>,
    }

    #[init]
    fn init() -> State {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        State {
            clocks: Cmu::new(p.Cmu).freeze(),
            _enable: si7021::enable(sensor!(p, ENABLE)),
            // SAFETY: the ones above aren't used again
            p: unsafe { Peripherals::steal() },
        }
    }

    struct Bench {
        i2c: DmaI2c,
        /// Counts the rising edges of SCL
        counter: Counter,
        /// A channel with a higher priority than the ones of the driver
        copy: Channel<'static>,
        /// A channel with a lower priority than them
        low: Channel<'static>,
        /// Where it copies to
        memory: &'static mut [u8; COPY],
    }

    fn bench(p: Peripherals, clocks: &Clocks) -> Bench {
        // SAFETY: the driver doesn't use the LDMA
        let dma = Dma::init(unsafe { p.Ldma.clone_unchecked() }, crate::Irqs);
        let scl = PinId::of(&sensor!(p, SCL));
        let i2c = efm32_s1_hal::i2c::I2c::new(
            sensor!(p, I2C),
            crate::Irqs,
            clocks,
            sensor!(p, SCL),
            sensor!(p, SDA),
            &Config::default(),
        )
        .with_dma(dma.ch1, dma.ch2);

        // The level of SCL goes to a PRS channel, whose rising edges are the clock of a timer
        scl.select_external_interrupt();
        let mut prs = Prs::new(p.Prs).split();
        prs.ch0.set_source(ChSource::Gpio(unwrap!(
            exti::Id::try_from(scl.number()).ok()
        )));
        let mut counter = Timer::new(
            p.Timer1,
            crate::Irqs,
            &timer::Config {
                clock: ClockSource::Channel1,
                ..Default::default()
            },
        );
        counter.channels.ch1.set_config(&ChannelConfig {
            input: ChannelInput::Prs(prs.ch0.id()),
            capture_edge: CaptureEdge::Rising,
            ..Default::default()
        });
        counter.start();

        Bench {
            i2c,
            counter,
            copy: dma.ch0,
            low: dma.ch3,
            memory: &mut unwrap!(cortex_m::singleton!(: Aligned = Aligned([0; COPY]))).0,
        }
    }

    /// What a transfer looked like
    #[derive(Clone, Copy, PartialEq, Eq, Format)]
    struct Seen {
        result: Result<(), Error>,
        /// Rising edges of SCL
        pulses: u16,
        bytes: [u8; LENGTH],
    }

    /// Read the identification without the DMA
    fn plain(i2c: &mut DmaI2c, counter: &Counter) -> Seen {
        let mut bytes = [0; LENGTH];
        let before = counter.count();
        let result = embedded_hal::i2c::I2c::write_read(i2c, si7021::ADDRESS, &COMMAND, &mut bytes);
        Seen {
            result,
            pulses: counter.count().wrapping_sub(before),
            bytes,
        }
    }

    /// Read the identification with the DMA. While the driver waits, `idle` is called again and again, with the rising edges
    /// of SCL since the start.
    fn read(i2c: &mut DmaI2c, counter: &Counter, mut idle: impl FnMut(u16)) -> Seen {
        let mut bytes = [0; LENGTH];
        let before = counter.count();
        let result = block_on_with(
            embedded_hal_async::i2c::I2c::write_read(i2c, si7021::ADDRESS, &COMMAND, &mut bytes),
            || idle(counter.count().wrapping_sub(before)),
        );
        Seen {
            result,
            pulses: counter.count().wrapping_sub(before),
            bytes,
        }
    }

    /// Check that the transfer is the same with and without the DMA, also on the bus. Returns it, and how many core clock
    /// cycles the whole of it and one of its bytes take.
    fn calibrate(i2c: &mut DmaI2c, counter: &Counter) -> (Seen, u32, u32) {
        // The first transfer of a driver frees the bus, which has pulses of its own
        plain(i2c, counter);
        let without = plain(i2c, counter);
        let start = DWT::cycle_count();
        let with = read(i2c, counter, |_| {});
        let cycles = DWT::cycle_count().wrapping_sub(start);
        assert_eq!(without.result, Ok(()));
        assert_eq!(with, without);
        assert_eq!(with.pulses, PULSES);
        (with, cycles, cycles * 9 / u32::from(PULSES))
    }

    /// Wait for the end of a copy, which can come after the one of the read
    fn finish<'t>(copying: Option<ChannelTransfer<'t, MemoryTransferParams<'t, u8>>>) {
        if let Some(mut copying) = copying {
            let result = loop {
                if let Some(result) = copying.try_resolve() {
                    break result;
                }
            };
            assert_eq!(result, Ok(()));
        }
    }

    /// Reads of a test, by what the busy DMA has done to them
    #[derive(Default)]
    struct Tally {
        reads: u32,
        /// The DMA has read in the very cycle in which a byte arrived, and then the byte before once more (errata I2C_E207).
        /// The driver can only report that.
        collisions: u32,
        wrong: u32,
    }

    impl Tally {
        /// Count a read which has `label` in the logs. It has to be the expected one, or to fail because of the errata, and
        /// then the next read has to work.
        fn add(
            &mut self,
            i2c: &mut DmaI2c,
            counter: &Counter,
            seen: &Seen,
            expected: &Seen,
            label: (u32, u32, u32),
        ) {
            self.reads += 1;
            if seen == expected {
                return;
            }
            if seen.result != Err(Error::Dma(dma::Error::Transfer)) {
                self.wrong += 1;
                if self.wrong <= EXAMPLES {
                    warn!("{}: {}", label, seen);
                }
                return;
            }
            self.collisions += 1;
            if self.collisions <= EXAMPLES {
                info!("{}: {}", label, seen);
            }
            // It first frees the bus, with pulses of its own
            let next = read(i2c, counter, |_| {});
            assert!(
                next.result == Ok(()) && next.bytes == expected.bytes,
                "after a failed read: {}",
                next
            );
        }
    }

    /// A copy starts on a channel with a higher priority, at any moment of a read. It lasts for several bytes on the bus, in
    /// which the RX channel of the driver isn't served.
    ///
    /// Before the DMA left the last three bytes of a read to the driver, the I2C also acknowledged the last one if the
    /// channel was late, and the sensor sent one byte more. Before the driver asked the DMA first and read the registers of
    /// the I2C afterwards, it could read a byte which the DMA had just taken, and return the one before twice.
    #[test]
    #[timeout(30)]
    fn read_while_the_dma_copies(State { p, clocks, _enable }: State) {
        /// Starts of the copy for each byte on the bus
        const STARTS: u32 = 16;

        let Bench {
            mut i2c,
            counter,
            mut copy,
            memory,
            ..
        } = bench(p, &clocks);
        let mut all_wrong = 0;
        for speed in SPEEDS {
            i2c.set_config(&Config::new(speed));
            let (expected, cycles, byte) = calibrate(&mut i2c, &counter);

            let mut tally = Tally::default();
            for step in 0..cycles * STARTS / byte + STARTS {
                // Bytes at odd addresses, which the DMA copies one by one, with four descriptors
                let (mut channel, mut to) = (Some(&mut copy), Some(&mut memory[1..]));
                let mut copying = None;
                let start = DWT::cycle_count();
                let seen = read(&mut i2c, &counter, |_| {
                    if DWT::cycle_count().wrapping_sub(start) >= byte * step / STARTS {
                        if let (Some(channel), Some(to)) = (channel.take(), to.take()) {
                            copying = Some(unwrap!(channel.memory_transfer(&SOURCE.0[1..], to)));
                        }
                    }
                });
                finish(copying);
                tally.add(&mut i2c, &counter, &seen, &expected, (step, STARTS, 0));
            }
            info!(
                "{}, a byte takes {} cycles, with a copy of {} bytes: {} of {} reads were wrong, and {} failed",
                speed,
                byte,
                COPY - 1,
                tally.wrong,
                tally.reads,
                tally.collisions
            );
            all_wrong += tally.wrong;
        }
        assert!(memory[1..] == SOURCE.0[1..]);
        assert_eq!(all_wrong, 0);
    }

    /// Wait for a number of core clock cycles which grows by 3 with each of the `short` rounds of a loop, and by one more
    /// with each of the `long` ones. The `extra` instructions don't take one cycle each, but add other numbers again. So all
    /// the values together reach every cycle.
    #[inline(never)]
    fn exact_delay(short: u32, (long, extra): (u32, u32)) {
        // SAFETY: only uses registers
        unsafe {
            core::arch::asm!(
                "2:",
                "subs {short}, #1",
                "bne 2b",
                "3:",
                "nop",
                "subs {long}, #1",
                "bne 3b",
                short = inout(reg) short + 1 => _,
                long = inout(reg) long + 1 => _,
                options(nomem, nostack),
            );
        }
        match extra {
            0 => {}
            1 => asm::nop(),
            _ => {
                asm::nop();
                asm::nop();
            }
        }
    }

    /// All the values for [`exact_delay`], for about `cycles`
    fn exact_delays(cycles: u32) -> impl Iterator<Item = (u32, (u32, u32))> {
        (0..3).flat_map(move |extra| {
            (0..4).flat_map(move |long| (0..cycles / 3).map(move |short| (short, (long, extra))))
        })
    }

    /// Numbers without a pattern: a linear congruential generator
    struct Random(u32);

    impl Random {
        /// The next number, below `limit`
        fn below(&mut self, limit: u32) -> u32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // The upper bits are the ones without a short period
            (self.0 >> 16) % limit
        }
    }

    /// A copy ends at the moment when a byte of the read arrives: at every cycle of the core clock around it.
    ///
    /// On a channel with a higher priority than the RX channel of the driver, the copy keeps that one waiting until its
    /// end, and the DMA then reads the byte before. In one of these cycles, the I2C loses track of its RX buffer (errata
    /// I2C_E207): the DMA reads the same byte once more, and stores it. Nothing can prevent that, so the read has to fail
    /// then, and the next one has to work. Before the driver looked for it, such a read returned a byte twice, without an
    /// error.
    ///
    /// On a channel with a lower priority, the copy lets the RX channel in after each of its blocks, long before the next
    /// byte arrives, so no read fails. Before a copy had blocks, it kept every other channel waiting until its end.
    ///
    /// The bus has a clock of its own: the I2C divides the one of the chip all the time, by 11 on the SLSTK3401A and by 13
    /// on the SLSTK3701A, and a transfer starts with the next cycle of the result. How long that takes depends on what the
    /// program did before, and the byte arrives that much later, while the copy starts where the test puts it. So a read
    /// only meets the errata with the right delay and the right wait for the bus together. Left to itself, the wait
    /// follows the delays of the sweep, in a pattern which changes with every build: with some builds, eight sweeps had
    /// no such read at all. Hence a pause of a random length before each read.
    #[test]
    #[timeout(60)]
    fn read_while_a_copy_ends_as_a_byte_arrives(State { p, clocks, _enable }: State) {
        /// The second byte of the read has its bits at the pulses 47 to 54 of SCL. It reaches the RX buffer at the end of
        /// the last one, where the first byte still is if the DMA hasn't taken it.
        const SECOND: u16 = 54;
        /// The copy starts so many pulses before that, at the earliest
        const BEFORE: u16 = 24;
        /// Bytes of the copy, as words with one descriptor: about as long as 19 pulses, with the time to start it
        const LENGTH: usize = COPY / 4;
        /// How often all the moments are tried until a read meets the errata. A sweep has about five such reads (1 to 10 in
        /// 32 sweeps on the two kits), so the first one is nearly always enough.
        const SWEEPS: u32 = 8;

        let Bench {
            mut i2c,
            counter,
            mut copy,
            mut low,
            memory,
        } = bench(p, &clocks);
        i2c.set_config(&Config::new(Speed::Fast));
        let (expected, _, byte) = calibrate(&mut i2c, &counter);

        // One read for each moment, with a copy on the channel
        let mut random = Random(0);
        let mut sweep = |channel: &mut Channel<'static>| {
            let mut tally = Tally::default();
            // The copy starts 24 to 17 pulses before the end of the byte
            for delay in exact_delays(byte * 7 / 9) {
                let (mut channel, mut to) = (Some(&mut *channel), Some(&mut memory[..LENGTH]));
                let mut copying = None;
                // Up to 33 cycles, which is more than one cycle of the bus clock
                exact_delay(random.below(8), (random.below(4), 0));
                let seen = read(&mut i2c, &counter, |pulses| {
                    if pulses >= SECOND - BEFORE {
                        if let (Some(channel), Some(to)) = (channel.take(), to.take()) {
                            exact_delay(delay.0, delay.1);
                            let from = &SOURCE.0[..LENGTH];
                            copying = Some(unwrap!(channel.memory_transfer(from, to)));
                        }
                    }
                });
                finish(copying);
                let label = (delay.0, delay.1 .0, delay.1 .1);
                tally.add(&mut i2c, &counter, &seen, &expected, label);
            }
            tally
        };

        let mut collisions = 0;
        for round in 0..SWEEPS {
            let tally = sweep(&mut copy);
            info!(
                "Round {}, a byte takes {} cycles, with a copy of {} bytes which ends around the second byte: {} of {} reads \
                 were wrong, and {} failed",
                round, byte, LENGTH, tally.wrong, tally.reads, tally.collisions
            );
            assert_eq!(tally.wrong, 0);
            collisions = tally.collisions;
            if collisions > 0 {
                break;
            }
        }
        // Otherwise the test has shown nothing
        assert!(collisions > 0);

        let tally = sweep(&mut low);
        info!(
            "With the copy on a channel with a lower priority: {} of {} reads were wrong, and {} failed",
            tally.wrong, tally.reads, tally.collisions
        );
        assert_eq!((tally.wrong, tally.collisions), (0, 0));
    }
}
