//! Memory-to-memory DMA transfer tests

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_s1_hal::dma::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        dma::{
            self,
            descriptor::Descriptor,
            transfer::{ChannelTransfer, MemoryTransferParams, TransferParams},
            ChReqSel, Dma, Word,
        },
        pac::LDMA,
    };
    use testsuite::{
        buf::{Buf, Pattern},
        chip, peri,
    };

    /// Largest number of units (bytes, half-words or words) moved by one descriptor
    const BLOCK: usize = Descriptor::MAX_TRANSFER_UNITS;

    /// Lengths of the transfers, in bytes
    ///
    /// The driver moves words if the number of elements and the addresses are multiples of 4, half-words if they are
    /// multiples of 2, and bytes otherwise.
    const LENGTHS: [usize; 13] = [
        0,
        1,
        2,
        3,
        4,
        // Bytes: 1 to 5 blocks
        BLOCK - 1,
        BLOCK + 1,
        4 * BLOCK + 1,
        // Half-words: 1 and 2 blocks
        2 * BLOCK - 2,
        2 * BLOCK + 2,
        // Words: 1 to 3 blocks
        4 * BLOCK,
        4 * BLOCK + 4,
        MAX_LENGTH,
    ];
    const MAX_LENGTH: usize = 8 * BLOCK + 4;

    static PATTERN: Pattern<MAX_LENGTH> = Pattern::new();

    fn as_words<W: Word>(bytes: &[u8]) -> &[W] {
        // SAFETY: any bytes make a valid `W`
        let (before, words, after) = unsafe { bytes.align_to() };
        assert!(before.is_empty() && after.is_empty());
        words
    }

    fn as_words_mut<W: Word>(bytes: &mut [u8]) -> &mut [W] {
        // SAFETY: any bytes make a valid `W`. Only the DMA writes to the words, so the padding stays initialized.
        let (before, words, after) = unsafe { bytes.align_to_mut() };
        assert!(before.is_empty() && after.is_empty());
        words
    }

    /// [`LENGTHS`], rounded up to a number of `W`s
    fn lengths<W: Word>() -> impl Iterator<Item = usize> {
        LENGTHS
            .into_iter()
            .map(|len| len.next_multiple_of(size_of::<W>()))
            .filter(|len| *len <= MAX_LENGTH)
    }

    fn wait<'t>(
        mut transfer: ChannelTransfer<'t, impl TransferParams<'t>>,
    ) -> Result<(), dma::Error> {
        loop {
            if let Some(result) = transfer.try_resolve() {
                break result;
            }
        }
    }

    /// The destination of the transfers, once per test. The stack doesn't have enough space for it.
    fn static_buf() -> &'static mut Buf<MAX_LENGTH> {
        unwrap!(cortex_m::singleton!(: Buf<MAX_LENGTH> = Buf::new()))
    }

    /// Copy [`PATTERN`] with all the [`LENGTHS`], as elements of type `W`
    fn check<W: Word>(ch: &mut dma::Channel<'_>, buf: &mut Buf<MAX_LENGTH>) {
        for len in lengths::<W>() {
            let src = as_words::<W>(&PATTERN[..len]);
            let dst = as_words_mut::<W>(&mut buf.clear()[..len]);
            unwrap!(wait(unwrap!(ch.memory_transfer(src, dst))));
            buf.check(("bytes", len), 0..len, |i| PATTERN[i]);
        }
    }

    #[init]
    fn init() -> Dma<'static> {
        let p = testsuite::init();
        Dma::new(p.Ldma, Irqs)
    }

    #[test]
    #[timeout(5)]
    fn integers(mut dma: Dma<'static>) {
        let buf = static_buf();
        check::<u8>(&mut dma.ch0, buf);
        check::<u16>(&mut dma.ch0, buf);
        check::<u32>(&mut dma.ch0, buf);
        check::<i64>(&mut dma.ch0, buf);
        check::<[u8; 3]>(&mut dma.ch0, buf);
        check::<[u16; 3]>(&mut dma.ch0, buf);
    }

    /// The alignment of the buffers also decides which units are used, and where the descriptors are stored
    #[test]
    #[timeout(10)]
    fn unaligned(mut dma: Dma<'static>) {
        let buf = static_buf();
        for (src_offset, dst_offset) in [(0, 1), (1, 0), (2, 2), (2, 1), (3, 3)] {
            for len in LENGTHS {
                let len = len.min(MAX_LENGTH - src_offset.max(dst_offset));
                let src = &PATTERN[src_offset..][..len];
                let dst = &mut buf.clear()[dst_offset..][..len];
                unwrap!(wait(unwrap!(dma.ch0.memory_transfer(src, dst))));
                buf.check(
                    ("offsets", src_offset, dst_offset, "bytes", len),
                    dst_offset..dst_offset + len,
                    |i| PATTERN[src_offset + i],
                );
            }
        }
    }

    /// The first and the last channel at the same time
    #[test]
    #[timeout(5)]
    fn parallel(mut dma: Dma<'static>) {
        const LEN: usize = 2 * BLOCK + 1;
        let mut buf = Buf::<{ 2 * LEN }>::new();

        let (dst0, dst1) = buf.clear().split_at_mut(LEN);
        let transfer0 = unwrap!(dma.ch0.memory_transfer(&PATTERN[..LEN], dst0));
        let transfer1 = unwrap!(peri!(dma, DMA_LAST).memory_transfer(&PATTERN[1..][..LEN], dst1));
        unwrap!(wait(transfer0));
        unwrap!(wait(transfer1));
        buf.check("parallel", 0..2 * LEN, |i| match i.checked_sub(LEN) {
            None => PATTERN[i],
            Some(i) => PATTERN[1 + i],
        });
    }

    /// A transfer in the memory lets a channel with a higher priority in after each of its blocks, and goes on afterwards. A
    /// channel with a lower priority waits until the whole transfer is over.
    ///
    /// Before such a transfer had blocks, the other channel waited for a whole descriptor, whatever its priority was.
    #[test]
    #[timeout(5)]
    fn priorities(mut dma: Dma<'static>) {
        /// Words for one descriptor
        const ONE: usize = 4 * BLOCK;
        let buf = static_buf();
        let mut small = Buf::<4>::new();

        // The length of the long transfer, and whether the short one has the higher priority
        for (len, is_higher) in [(ONE, true), (ONE, false), (MAX_LENGTH, false)] {
            let (high, low) = (&mut dma.ch0, &mut peri!(dma, DMA_LAST));
            let (long, short) = match is_higher {
                true => (low, high),
                false => (high, low),
            };
            let (dst, short_dst) = (&mut buf.clear()[..len], small.clear());
            // Without interrupts, so that the long transfer isn't over before the CPU has started the short one
            let is_running = critical_section::with(|_| {
                let mut long = unwrap!(long.memory_transfer(&PATTERN[..len], dst));
                unwrap!(wait(unwrap!(
                    short.memory_transfer(&PATTERN[..4], short_dst)
                )));
                match long.try_resolve() {
                    Some(result) => {
                        unwrap!(result);
                        false
                    }
                    None => {
                        unwrap!(wait(long));
                        true
                    }
                }
            });
            assert_eq!(is_running, is_higher, "{} bytes", len);
            buf.check(("long", len, is_higher), 0..len, |i| PATTERN[i]);
            small.check(("short", len, is_higher), 0..4, |i| PATTERN[i]);
        }
    }

    /// A transfer also ends where the interrupt handler can't run, and the handler leaves the channels without an interrupt alone
    #[test]
    #[timeout(5)]
    fn without_interrupt(mut dma: Dma<'static>) {
        use efm32_s1_hal::pac::LDMA;
        const LEN: usize = 64;
        let buf = static_buf();
        let (dst0, dst1) = buf.clear()[..2 * LEN].split_at_mut(LEN);

        critical_section::with(|_| {
            unwrap!(wait(unwrap!(dma
                .ch0
                .memory_transfer(&PATTERN[..LEN], dst0))));
        });

        let mut polled = critical_section::with(|_| {
            let transfer = unwrap!(dma.ch0.memory_transfer(&PATTERN[..LEN], dst0));
            LDMA.ien().modify(|w| w.0 &= !1);
            transfer
        });
        // The handler runs for the other channel
        unwrap!(wait(unwrap!(
            peri!(dma, DMA_LAST).memory_transfer(&PATTERN[..LEN], dst1)
        )));
        assert_eq!(LDMA.if_().read().0 & 1, 1);
        assert_eq!(polled.try_resolve(), Some(Ok(())));
        drop(polled);
        buf.check("both", 0..2 * LEN, |i| PATTERN[i % LEN]);
    }

    /// The peripheral request of a channel can be read back
    #[test]
    #[timeout(5)]
    fn peripheral_request(mut dma: Dma<'static>) {
        for request in [
            ChReqSel::PrsReq0,
            ChReqSel::PrsReq1,
            ChReqSel::Usart0RxDataAvl,
            ChReqSel::Usart1TxBlRight,
            ChReqSel::Timer1Cc3,
        ] {
            dma.ch1.set_peripheral_req(request);
            assert_eq!(dma.ch1.peripheral_req(), request);
        }
        dma.ch1.reset();
        assert_eq!(dma.ch1.peripheral_req(), ChReqSel::None);
    }

    /// A bus error ends the transfer (RM 7.3.5)
    #[test]
    #[timeout(5)]
    fn error(mut dma: Dma<'static>) {
        let mut dst = [0u8; 4];
        // SAFETY: only the DMA accesses the slice, which is what the test is for
        let src = unsafe { core::slice::from_raw_parts(chip::UNMAPPED as *const u8, dst.len()) };
        let result = wait(unwrap!(dma.ch0.memory_transfer(src, &mut dst)));
        assert!(
            matches!(result, Err(dma::Error::Transfer)),
            "got {}",
            result
        );
    }

    /// Two channels which fail before the interrupt handler runs both get their error, although the DMA only names the
    /// one which has failed last (`STATUS.CHERROR`)
    #[test]
    #[timeout(5)]
    fn two_errors(mut dma: Dma<'static>) {
        type Transfer<'t> = ChannelTransfer<'t, MemoryTransferParams<'t, u8>>;

        fn check(transfers: &mut [Transfer<'_>; 3], case: (bool, bool)) {
            // They are all over
            let results = transfers
                .each_mut()
                .map(|transfer| (0..100).find_map(|_| transfer.try_resolve()));
            let failed = Some(Err(dma::Error::Transfer));
            assert_eq!(results, [failed, failed, Some(Ok(()))], "{}", case);
        }

        // SAFETY: only the DMA accesses the slice, which is what the test is for
        let unmapped = unsafe { core::slice::from_raw_parts(chip::UNMAPPED as *const u8, 4) };
        let (mut a, mut b, mut c) = ([0u8; 4], [0u8; 4], [0u8; 4]);

        // The results are taken before the interrupt handler can run, or after it
        for with_handler in [false, true] {
            for is_swapped in [false, true] {
                let (first, second) = match is_swapped {
                    false => (&mut dma.ch0, &mut dma.ch1),
                    true => (&mut dma.ch1, &mut dma.ch0),
                };
                let mut transfers = critical_section::with(|_| {
                    let mut transfers = [
                        unwrap!(first.memory_transfer(unmapped, &mut a)),
                        unwrap!(second.memory_transfer(unmapped, &mut b)),
                        // A good one next to them
                        unwrap!(dma.ch2.memory_transfer(&PATTERN[..4], &mut c)),
                    ];
                    cortex_m::asm::delay(1_000);
                    if !with_handler {
                        check(&mut transfers, (with_handler, is_swapped));
                    }
                    transfers
                });
                if with_handler {
                    check(&mut transfers, (with_handler, is_swapped));
                }
                drop(transfers);
                assert_eq!(c, PATTERN[..4]);

                // No error is left for the next transfers
                assert!(!LDMA.if_().read().error());
                for channel in [&mut dma.ch0, &mut dma.ch1] {
                    c = [0; 4];
                    unwrap!(wait(unwrap!(
                        channel.memory_transfer(&PATTERN[4..8], &mut c)
                    )));
                    assert_eq!(c, PATTERN[4..8]);
                }
            }
        }
    }

    /// The error of a transfer which was cancelled before the interrupt handler ran isn't taken for the one of the next
    /// transfer of its channel, which is still on its way then
    #[test]
    #[timeout(5)]
    fn error_of_a_cancelled_transfer(mut dma: Dma<'static>) {
        /// Bytes, which take the DMA longer than the interrupt handler needs to run
        const LEN: usize = BLOCK + 1;
        let buf = static_buf();
        // SAFETY: only the DMA accesses the slice, which is what the test is for
        let unmapped = unsafe { core::slice::from_raw_parts(chip::UNMAPPED as *const u8, 4) };
        let mut small = [0u8; 4];

        let dst = &mut buf.clear()[..LEN];
        let transfer = critical_section::with(|_| {
            let failed = unwrap!(dma.ch0.memory_transfer(unmapped, &mut small));
            cortex_m::asm::delay(1_000);
            // Nobody has looked at its result
            drop(failed);
            unwrap!(dma.ch0.memory_transfer(&PATTERN[..LEN], dst))
        });
        assert_eq!(wait(transfer), Ok(()));
        buf.check("after an error", 0..LEN, |i| PATTERN[i]);
        assert!(!LDMA.if_().read().error());
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn integers_async(mut dma: Dma<'static>) {
        let buf = static_buf();
        for len in LENGTHS {
            let dst = &mut buf.clear()[..len];
            unwrap!(dma.ch0.memory_transfer_async(&PATTERN[..len], dst).await);
            buf.check(("bytes", len), 0..len, |i| PATTERN[i]);
        }
    }
}
