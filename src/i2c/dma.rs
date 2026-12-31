//! Async I2C driver with DMA transfers

use super::{Config, Error, Instance, LowLevel, Transaction, bulk::Bulk};
use crate::{
    dma::{
        self, Channel,
        descriptor::{Addr, AddrInc, Descriptor, TransferDescriptor, UnitSize},
        list::{DescList, FinMode},
    },
    pac::i2c::I2c as Regs,
};
use core::{
    sync::atomic::{Ordering, compiler_fence},
    task::Waker,
};
use embedded_hal::i2c::{ErrorType, Operation, SevenBitAddress};

/// Async I2C master with DMA transfers
///
/// Create it with [`super::I2c::with_dma`]. Use it with the trait `embedded_hal_async::i2c::I2c`, or also with
/// [`embedded_hal::i2c::I2c`]. The functions of the latter don't use the DMA.
///
/// The task only wakes up a few times for each operation of a transfer, instead of once for each byte. Operations with less
/// than 8 bytes don't use the DMA, since they would hardly get faster.
///
/// If a future is dropped before it's done, the transfer stops right away, in the middle of a byte. The next transfer frees the
/// bus.
///
/// # Other DMA channels
///
/// The DMA serves the channel with the lowest number first, see [`crate::dma`]. While it's busy with another channel, the
/// bus waits, and no byte gets lost. Only a transfer in the memory ([`Channel::memory_transfer`]) keeps the others waiting
/// for long.
///
/// A read can then fail with [`Error::Dma`]: if its channel is served in the very cycle in which the next byte arrives, the
/// hardware stores a byte twice (errata I2C_E207), which the driver can only report. This needs a copy on a channel with a
/// lower number than the RX channel, which then waits until the end of the copy. A copy on a channel with a higher number
/// lets the RX channel in after 32 units, long before the next byte. So give the channels of the I2C lower numbers than
/// the ones which copy memory, or repeat a read which fails with this error.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct I2c<'d, T: Instance> {
    low_level: LowLevel<'d, T>,
    tx: Channel<'d>,
    rx: Channel<'d>,
    descriptors: [Descriptor; 1],
}

impl<'d, T: Instance> I2c<'d, T> {
    pub(super) fn new(
        low_level: LowLevel<'d, T>,
        mut tx: Channel<'d>,
        mut rx: Channel<'d>,
    ) -> Self {
        tx.reset();
        rx.reset();
        tx.set_peripheral_req(T::TX_REQUEST);
        rx.set_peripheral_req(T::RX_REQUEST);
        Self {
            low_level,
            tx,
            rx,
            descriptors: [Descriptor::default(); _],
        }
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
        let channels = Channels {
            rx_address: self.rx.regs().dst().read(),
            tx: self.tx.reborrow(),
            rx: self.rx.reborrow(),
            descriptors: &mut self.descriptors,
            active: None,
            error: None,
        };
        Transaction::start(&mut self.low_level, channels, address, operations)?
            .wait()
            .await
    }
}

/// Smallest number of bytes for the DMA
const MIN: usize = 8;

/// The DMA channel which is moving bytes
#[derive(Clone, Copy)]
enum Active {
    Tx,
    Rx,
}

/// The DMA channels, during a transfer
struct Channels<'t> {
    tx: Channel<'t>,
    rx: Channel<'t>,
    descriptors: &'t mut [Descriptor; 1],
    active: Option<Active>,
    /// Where the DMA writes the next byte to, when it was last checked
    rx_address: u32,
    error: Option<dma::Error>,
}

impl Bulk for Channels<'_> {
    fn write(&mut self, regs: Regs, bytes: &[u8]) -> usize {
        let count = bytes.len().min(Descriptor::MAX_TRANSFER_UNITS);
        let Ok(units) = count.try_into() else {
            return 0;
        };
        if count < MIN {
            return 0;
        }

        // The DMA wakes the task when it has moved the bytes, like at the end of every list. The I2C still has to send the
        // last ones then, and only its own interrupts are enabled from there on.
        //
        // Without the single requests, the DMA only writes a byte when the TX buffer is empty, and not whenever one of its
        // two bytes is free (RM 7.3.4.1, 15.3.13). With them, a channel which was served late wrote one byte too many when
        // the peripheral clock was a third of the core clock: the three which the empty buffer and the shift register take,
        // and at once a fourth one, which was lost (measured on the EFM32PG1B and the EFM32GG11B, with no other divider up
        // to 16).
        let descriptor = TransferDescriptor::new(
            Addr::Absolute(bytes.as_ptr().addr()),
            Addr::Absolute(regs.txdata().as_ptr().addr()),
            units,
            UnitSize::Byte,
        )
        .with_src_inc(AddrInc::One)
        .with_dst_inc(AddrInc::None)
        .with_ignore_single_requests(true);

        compiler_fence(Ordering::Release);
        // SAFETY: the transfer borrows the bytes until it's dropped, which stops the channel
        unsafe { self.tx.raw_transfer(&descriptor, false) };
        self.active = Some(Active::Tx);
        count
    }

    fn read(&mut self, regs: Regs, bytes: &mut [u8]) -> usize {
        // The driver acknowledges the last byte itself, or not, so the automatic acknowledges have to be off before it arrives.
        // The descriptor which does that can be late, like the whole channel, if the DMA is busy with another one. Until then,
        // the I2C acknowledges each byte which enters its RX buffer: at most the two after the last one of the DMA, since the
        // third one waits in the shift register as long as the buffer is full. So the driver reads the last three bytes.
        let count = bytes
            .len()
            .saturating_sub(3)
            .min(Descriptor::MAX_TRANSFER_UNITS);
        let Ok(units) = count.try_into() else {
            return 0;
        };
        if bytes.len() < MIN {
            return 0;
        }

        let mut ctrl = regs.ctrl().read();
        ctrl.set_autoack(false);
        let mut list = DescList::new(self.descriptors);
        let last = dma::descriptor::ImmediateDescriptor::new(ctrl.0, regs.ctrl().as_ptr().addr());
        if list.push_immediate(last).is_err() {
            return 0;
        }
        let descriptor = list.into_transfer_descriptor(
            TransferDescriptor::new(
                Addr::Absolute(regs.rxdata().as_ptr().addr()),
                Addr::Absolute(bytes.as_mut_ptr().addr()),
                units,
                UnitSize::Byte,
            )
            .with_src_inc(AddrInc::None)
            .with_dst_inc(AddrInc::One),
            FinMode::None,
        );

        compiler_fence(Ordering::Release);
        // SAFETY: the transfer borrows the bytes and the descriptors until it's dropped, which stops the channel
        unsafe { self.rx.raw_transfer(&descriptor, false) };
        self.active = Some(Active::Rx);
        count
    }

    fn is_busy(&mut self) -> Result<bool, Error> {
        let channel = match self.active {
            Some(Active::Tx) => &self.tx,
            Some(Active::Rx) => &self.rx,
            None => return Ok(false),
        };
        if let Some(Err(error)) = channel.take_result() {
            self.error = Some(error);
        }
        if let Some(error) = self.error {
            return Err(Error::Dma(error));
        }
        if channel.done() {
            channel.disable();
            self.active = None;
            compiler_fence(Ordering::Acquire);
        }
        Ok(self.active.is_some())
    }

    fn has_received(&mut self) -> bool {
        let address = self.rx.regs().dst().read();
        core::mem::replace(&mut self.rx_address, address) != address
    }

    fn stop(&mut self) {
        if self.active.take().is_some() {
            self.tx.cancel();
            self.rx.cancel();
        }
    }

    fn register_waker(&self, waker: &Waker) {
        self.tx.register_waker(waker);
        self.rx.register_waker(waker);
    }
}
