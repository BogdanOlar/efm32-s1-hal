//! Async I2C driver

use super::{
    Config, Error, Instance, LowLevel, SclPin, SdaPin, SealedInstance, Transaction,
    bulk::{Bulk, NoBulk},
    dma, subtract_timeouts,
};
use crate::{
    chip::I2C_COUNT,
    cmu::Clocks,
    dma::Channel,
    emu::{HfGuard, HfUser},
    interrupt,
    pac::i2c::regs::If,
};
use core::{
    future::poll_fn,
    marker::PhantomData,
    sync::atomic::{AtomicU32, Ordering},
};
use embassy_hal_internal::Peri;
use embassy_sync::waitqueue::AtomicWaker;
use embedded_hal::i2c::{ErrorType, Operation, SevenBitAddress};
use interrupt::typelevel::Interrupt as _;

static WAKERS: [AtomicWaker; I2C_COUNT] = [const { AtomicWaker::new() }; _];

/// [`Transaction::remaining`], while the interrupts are enabled
static REMAINING: [AtomicU32; I2C_COUNT] = [const { AtomicU32::new(0) }; _];

/// I2C interrupt handler, to be bound to the interrupt of the I2C with [`crate::bind_interrupts!`]
///
/// ```rust,ignore
/// bind_interrupts!(struct Irqs {
///     I2C0 => i2c::InterruptHandler<peripherals::I2c0>;
/// });
/// ```
///
/// It wakes the task which waits for the transfer. That one clears the flags.
pub struct InterruptHandler<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> interrupt::typelevel::Handler<T::Interrupt> for InterruptHandler<T> {
    unsafe fn on_interrupt() {
        let regs = T::REGS;
        let mut flags = If(regs.if_().read().0 & regs.ien().read().0);

        // These two come again and again while a device keeps the bus waiting. Don't wake the task for each of them.
        let (clto, bito) = (flags.clto(), flags.bito());
        regs.ifc().write(|w| {
            w.set_clto(clto);
            w.set_bito(bito);
        });
        let remaining = subtract_timeouts(REMAINING[T::INDEX].load(Ordering::Relaxed), clto, bito);
        REMAINING[T::INDEX].store(remaining, Ordering::Relaxed);
        flags.set_clto(false);
        flags.set_bito(false);

        if flags.0 != 0 || remaining == 0 {
            regs.ien().write(|_| {});
            WAKERS[T::INDEX].wake();
        }
    }
}

/// Async I2C master
///
/// Use it with the trait `embedded_hal_async::i2c::I2c`, or also with [`embedded_hal::i2c::I2c`], see the
/// [module documentation](super).
///
/// The task wakes up for each byte which is read, and for each two bytes which are written. The bus waits for the task, so
/// nothing gets lost if other ones keep the executor busy.
///
/// If a future is dropped before it's done, the transfer stops right away, in the middle of a byte. The next transfer frees the
/// bus.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct I2c<'d, T: Instance> {
    low_level: LowLevel<'d, T>,
}

impl<'d, T: Instance> I2c<'d, T> {
    /// New async I2C master
    ///
    /// The interrupt of the I2C must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], and is enabled in the
    /// NVIC.
    ///
    /// The I2C is clocked by the `HFPERCLK`, whose frequency must not change afterwards. Dropping the driver disconnects the
    /// pins.
    pub fn new(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        clocks: &Clocks,
        scl: Peri<'d, impl SclPin<T>>,
        sda: Peri<'d, impl SdaPin<T>>,
        config: &Config,
    ) -> Self {
        let low_level = LowLevel::new(peri, clocks, scl, sda, config);

        T::Interrupt::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding`)
        unsafe { T::Interrupt::enable() };

        Self { low_level }
    }

    /// Have the DMA move the bytes, so that the task wakes up less often
    ///
    /// The channels can have any numbers, but lower ones than the channels which copy memory are better, see [`dma::I2c`].
    /// Pass `dma.ch0.reborrow()` to get a channel back when the driver is dropped.
    #[must_use]
    pub fn with_dma(self, tx: Channel<'d>, rx: Channel<'d>) -> dma::I2c<'d, T> {
        dma::I2c::new(self.low_level, tx, rx)
    }

    /// Change the configuration
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Frequency of SCL in Hz, without the time which its edges take
    pub fn frequency(&self) -> u32 {
        self.low_level.frequency
    }
}

impl<T: Instance, B: Bulk> Transaction<'_, '_, '_, T, B> {
    /// Wait until the transfer is complete
    pub(super) async fn wait(mut self) -> Result<(), Error> {
        let index = <T as SealedInstance>::INDEX;
        let _guard = HfGuard::new(HfUser::I2c(index));
        REMAINING[index].store(self.remaining, Ordering::Relaxed);

        poll_fn(|cx| {
            WAKERS[index].register(cx.waker());
            self.bulk.register_waker(cx.waker());

            // The interrupts can still be enabled, if something else has woken the task
            let regs = self.bus.peri.regs();
            regs.ien().write(|_| {});
            self.remaining = REMAINING[index].load(Ordering::Relaxed);

            let result = self.poll();
            if result.is_pending() {
                REMAINING[index].store(self.remaining, Ordering::Relaxed);
                let interrupts = self.interrupts();
                regs.ien().write_value(interrupts);
            }
            result
        })
        .await
    }
}

impl<T: Instance> ErrorType for I2c<'_, T> {
    type Error = Error;
}

impl<T: Instance> embedded_hal::i2c::I2c for I2c<'_, T> {
    fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        self.low_level.transaction_blocking(address, operations)
    }
}

impl<T: Instance> embedded_hal_async::i2c::I2c for I2c<'_, T> {
    async fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        Transaction::start(&mut self.low_level, NoBulk, address, operations)?
            .wait()
            .await
    }
}
