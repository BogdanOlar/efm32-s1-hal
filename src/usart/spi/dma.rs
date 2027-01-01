//! SPI bus with DMA transfers

pub use crate::dma::Word;

/// Longest transfer, in bytes: 528384. A longer one fails with [`dma::Error::InvalidTransferSize`]
pub const MAX_LENGTH: usize = dma::list::MAX_UNITS;
use crate::{
    dma::{
        self,
        descriptor::{Descriptor, TransferDescriptor, UnitSize},
        list::{self, FinMode, TargetAddr},
        transfer::{self, NoParams},
    },
    emu::HfUser,
    usart::spi::{Config, Error, Instance, Parts, SpiLowLevel, TX_FILLER_BYTE, wait_idle},
};
use embassy_hal_internal::Peri;
use embedded_hal::spi::ErrorType;

/// Maximum number of DMA descriptors in [`SpiDma::descriptors`]
const DESC_COUNT: usize = 6;

/// Dma-based Spi driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Spi<'d, T: Instance> {
    low_level: SpiLowLevel<'d, T>,
    tx: dma::Channel<'d>,
    rx: dma::Channel<'d>,
    tx_descriptors: [Descriptor; DESC_COUNT],
    rx_descriptors: [Descriptor; DESC_COUNT],
}

impl<'d, T: Instance> Spi<'d, T> {
    /// Spi Master implementation using Dma channels.
    ///
    /// Implements both [`embedded_hal::spi::SpiBus`], as well as `embedded_hal_async::spi::SpiBus` (if one of the
    /// `efemb-timdrv-*` crate features is enabled).
    ///
    /// The two DMA channels can be given in any order: the driver receives with the one which has the lower number, and
    /// sends with the other one. The DMA then serves the receiver first, as the errata USART_E203 requires, since
    /// received bytes could get lost otherwise, and the transfer would never end.
    ///
    /// Pass `dma.ch0.reborrow()` to get a channel back when the driver is dropped.
    pub fn new(
        pins: Parts<'d, T>,
        config: &Config,
        channel_a: dma::Channel<'d>,
        channel_b: dma::Channel<'d>,
    ) -> Self {
        // The lower number has the higher priority
        let (mut rx, mut tx) = if (channel_a.id() as u8) < channel_b.id() as u8 {
            (channel_a, channel_b)
        } else {
            (channel_b, channel_a)
        };
        let low_level = SpiLowLevel::new(pins, config);
        tx.reset();
        rx.reset();

        tx.set_peripheral_req(T::TX_REQUEST);
        rx.set_peripheral_req(T::RX_REQUEST);

        Self {
            low_level,
            tx,
            rx,
            tx_descriptors: [Descriptor::default(); _],
            rx_descriptors: [Descriptor::default(); _],
        }
    }

    /// Set driver config
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Start an SPI transaction.
    ///
    /// `write` is written to the slave on MOSI and words received on MISO are stored in `read`.
    ///
    /// Dropping the returned [`Transfer`] before it's done cancels the transfer. This waits until the byte which is being
    /// sent is complete, so the chip select can be released right after it.
    pub fn transfer_nb<'stl, W: Word>(
        &'stl mut self,
        read: &'stl mut [W],
        write: &'stl [W],
    ) -> Result<Transfer<'stl, T, TxParam<'stl, W>, RxParam<'stl, W>>, Error> {
        // FIXME: unit is limited to Byte until we convince the Spi to accept other `UnitSize`s
        let unit = UnitSize::Byte;
        let write_addr = write.as_ptr().addr();
        let write_bytes = core::mem::size_of_val(write);
        let read_addr = read.as_ptr().addr();
        let read_bytes = core::mem::size_of_val(read);

        let write_units = write_bytes / unit.byte_count();
        let read_units = read_bytes / unit.byte_count();

        // Only start DMA transfers if there is something to transfer
        if read_units.max(write_units) > 0 {
            let (tx_desc, rx_desc) =
                self.build_descriptors(unit, write_addr, write_units, read_addr, read_units)?;

            // The USART and its two channels keep the chip in EM1 until `Transfer::finish`, each under its own name.
            // Only the channel which receives has an interrupt. It's done last, since its last byte arrives after the
            // other channel has written its last one, and the task then finds both done: one interrupt and one poll
            HfUser::Usart(T::INDEX).start();
            let rx = self
                .rx
                .peripheral_transfer(&rx_desc, false, true, RxParam { _read: read });
            let tx = self
                .tx
                .peripheral_transfer(&tx_desc, true, false, TxParam { _write: write });
            Ok(Transfer::new(self.low_level.peri.reborrow(), tx, rx))
        } else {
            // Create a dummy spi transfer which resolves on the first poll with Transfer::try_resolve()

            Ok(Transfer::new(
                self.low_level.peri.reborrow(),
                self.tx
                    .dummy_peripheral_transfer(TxParam { _write: write })?,
                self.rx.dummy_peripheral_transfer(RxParam { _read: read })?,
            ))
        }
    }

    /// Start an SPI transaction.
    ///
    /// The contents of `words` are written to the slave, and the received words are stored into the same `words`
    /// buffer, overwriting it.
    ///
    /// Dropping the returned [`Transfer`] before it's done cancels the transfer, like in [`Self::transfer_nb`]. `words`
    /// then holds a mix of received words and words which were to be written.
    pub fn transfer_in_place_nb<'stl, W: Word>(
        &'stl mut self,
        words: &'stl mut [W],
    ) -> Result<Transfer<'stl, T, NoParams, RxParam<'stl, W>>, Error> {
        // FIXME: unit is limited to Byte until we convince the Spi to accept other `UnitSize`s
        let unit = UnitSize::Byte;
        let addr = words.as_mut_ptr().addr();
        let units = core::mem::size_of_val(words) / unit.byte_count();

        // The RX transfer borrows `words` for both directions
        let rx_params = RxParam { _read: words };
        let tx_params = NoParams {};

        // Only start DMA transfers if there is something to transfer
        if units > 0 {
            let (tx_desc, rx_desc) = self.build_descriptors(unit, addr, units, addr, units)?;

            // As in `transfer_nb`
            HfUser::Usart(T::INDEX).start();
            let rx = self
                .rx
                .peripheral_transfer(&rx_desc, false, true, rx_params);
            let tx = self
                .tx
                .peripheral_transfer(&tx_desc, true, false, tx_params);
            Ok(Transfer::new(self.low_level.peri.reborrow(), tx, rx))
        } else {
            // Create a dummy spi transfer which resolves on the first poll with Transfer::try_resolve()
            Ok(Transfer::new(
                self.low_level.peri.reborrow(),
                self.tx.dummy_peripheral_transfer(tx_params)?,
                self.rx.dummy_peripheral_transfer(rx_params)?,
            ))
        }
    }

    /// Wait until all operations have completed and the bus is idle.
    pub fn flush_blocking<'stl, TXP: transfer::Params<'stl>, RXP: transfer::Params<'stl>>(
        mut transfer: Transfer<'stl, T, TXP, RXP>,
    ) -> Result<(), Error> {
        loop {
            if let Some(result) = transfer.try_resolve() {
                break result;
            }
        }
    }

    /// Do an async SPI transaction.
    ///
    /// `write` is written to the slave on MOSI and words received on MISO are stored in `read`.
    ///
    /// Dropping the future cancels the transfer, like in [`Self::transfer_nb`].
    #[cfg(feature = "_efemb")]
    pub async fn transfer_async<W: Word>(
        &mut self,
        read: &mut [W],
        write: &[W],
    ) -> Result<(), Error> {
        self.transfer_nb(read, write)?.wait().await
    }

    /// Do an async SPI transaction.
    ///
    /// The contents of `words` are written to the slave, and the received words are stored into the same `words`
    /// buffer, overwriting it.
    ///
    /// Dropping the future cancels the transfer, like in [`Self::transfer_in_place_nb`].
    #[cfg(feature = "_efemb")]
    pub async fn transfer_in_place_async<W: Word>(&mut self, words: &mut [W]) -> Result<(), Error> {
        self.transfer_in_place_nb(words)?.wait().await
    }

    /// Helper method to create the descriptor list for an SPI transaction
    ///
    /// Returns the TX and RX descriptors which can be used to start DMA transfers
    fn build_descriptors(
        &mut self,
        unit: UnitSize,
        tx_addr: usize,
        tx_units: usize,
        rx_addr: usize,
        rx_units: usize,
    ) -> Result<(TransferDescriptor, TransferDescriptor), Error> {
        let total_units = tx_units.max(rx_units);
        if total_units == 0 {
            return Err(Error::Dma(dma::Error::InvalidTransferSize));
        }

        #[cfg(feature = "debug-spi-dma-info")]
        info!("UNIT {:?}", unit);

        let usart_p = self.low_level.peri.regs();
        let mut tx_list = list::List::new(&mut self.tx_descriptors);
        let mut rx_list = list::List::new(&mut self.rx_descriptors);

        let tx_filler_units = total_units - tx_units;
        let rx_filler_units = total_units - rx_units;

        static TX_FILLER: u32 = u32::from_le_bytes([
            TX_FILLER_BYTE,
            TX_FILLER_BYTE,
            TX_FILLER_BYTE,
            TX_FILLER_BYTE,
        ]);
        static mut RX_SINK: u32 = 0;

        let per_tx_addr = usart_p.txdata().as_ptr().addr();
        let per_rx_addr = usart_p.rxdata().as_ptr().addr();

        let tx_desc = if tx_units > 0 {
            #[cfg(feature = "debug-spi-dma-info")]
            info!("TX: tx_units {}", tx_units);

            let desc = dma::list::reduced(
                &self.tx,
                TargetAddr::IncrementOne(tx_addr),
                TargetAddr::Fixed(per_tx_addr),
                unit,
                tx_units,
                true,
                &mut tx_list,
            )?;

            if tx_filler_units > 0 {
                #[cfg(feature = "debug-spi-dma-info")]
                info!("TX tx_filler_units {}", tx_filler_units);

                dma::list::extended(
                    &self.tx,
                    TargetAddr::Fixed((&TX_FILLER) as *const u32 as usize),
                    TargetAddr::Fixed(per_tx_addr),
                    unit,
                    tx_filler_units,
                    true,
                    &mut tx_list,
                )?;
            }

            tx_list.into_transfer_descriptor(desc, FinMode::DoneIFS)
        } else {
            #[cfg(feature = "debug-spi-dma-info")]
            info!("TX tx_filler_units {}", tx_filler_units);

            let desc = dma::list::reduced(
                &self.tx,
                TargetAddr::Fixed((&TX_FILLER) as *const u32 as usize),
                TargetAddr::Fixed(per_tx_addr),
                unit,
                tx_filler_units,
                true,
                &mut tx_list,
            )?;

            tx_list.into_transfer_descriptor(desc, FinMode::DoneIFS)
        };

        let rx_desc = if rx_units > 0 {
            #[cfg(feature = "debug-spi-dma-info")]
            info!("RX: rx_units {}", rx_units);

            let desc = dma::list::reduced(
                &self.rx,
                TargetAddr::Fixed(per_rx_addr),
                TargetAddr::IncrementOne(rx_addr),
                unit,
                rx_units,
                false,
                &mut rx_list,
            )?;

            if rx_filler_units > 0 {
                #[cfg(feature = "debug-spi-dma-info")]
                info!("RX rx_filler_units {}", tx_filler_units);

                dma::list::extended(
                    &self.rx,
                    TargetAddr::Fixed(per_rx_addr),
                    TargetAddr::Fixed((&raw const RX_SINK) as usize),
                    unit,
                    rx_filler_units,
                    false,
                    &mut rx_list,
                )?;
            }

            rx_list.into_transfer_descriptor(desc, FinMode::DoneIFS)
        } else {
            #[cfg(feature = "debug-spi-dma-info")]
            info!("RX tx_filler_units {}", tx_filler_units);

            let desc = dma::list::reduced(
                &self.rx,
                TargetAddr::Fixed(per_rx_addr),
                TargetAddr::Fixed((&raw const RX_SINK) as usize),
                unit,
                rx_filler_units,
                false,
                &mut rx_list,
            )?;

            rx_list.into_transfer_descriptor(desc, FinMode::DoneIFS)
        };

        Ok((tx_desc, rx_desc))
    }
}

impl<'d, T: Instance> ErrorType for Spi<'d, T> {
    type Error = Error;
}

impl<'d, T: Instance> embedded_hal::spi::SpiBus for Spi<'d, T> {
    fn read(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.transfer(words, &[])
    }

    fn write(&mut self, words: &[u8]) -> Result<(), Self::Error> {
        self.transfer(&mut [], words)
    }

    fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Self::Error> {
        // unfortunatelly the transfer _has_ to be blocking, otherwise we can't guarantee that the dma::Channel, `read`,
        // and `write` are not used while the transfer is active
        Self::flush_blocking(self.transfer_nb(read, write)?)
    }

    fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        // The transfer has to be blocking, for the same reason as in `transfer()`
        Self::flush_blocking(self.transfer_in_place_nb(words)?)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        // Nothing to wait for: the bus is idle at the end of each transfer
        Ok(())
    }
}

#[cfg(feature = "_efemb")]
impl<'d, T: Instance> embedded_hal_async::spi::SpiBus for Spi<'d, T> {
    async fn read(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.transfer_async(words, &[]).await
    }

    async fn write(&mut self, words: &[u8]) -> Result<(), Self::Error> {
        self.transfer_async(&mut [], words).await
    }

    async fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Self::Error> {
        self.transfer_async(read, write).await
    }

    async fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.transfer_in_place_async(words).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        // Nothing to wait for: the bus is idle at the end of each transfer
        Ok(())
    }
}

/// Spi transfer token
///
/// Borrows the Spi driver and the transfer buffers while the transfer is active. Dropping it stops the DMA, so don't pass it
/// to [`core::mem::forget`] unless the buffers are `'static`: the DMA would go on using them.
///
/// The bus is idle at the end of the transfer, whether it's complete, has failed or was canceled.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Transfer<'stl, T: Instance, TXP: transfer::Params<'stl>, RXP: transfer::Params<'stl>> {
    peri: Peri<'stl, T>,
    tx: dma::Transfer<'stl, TXP>,
    tx_res: Option<Result<(), dma::Error>>,
    rx: dma::Transfer<'stl, RXP>,
    rx_res: Option<Result<(), dma::Error>>,
    /// Whether the bus is idle again, and nothing is left to stop
    is_finished: bool,
}

impl<'stl, T: Instance, TXP: transfer::Params<'stl>, RXP: transfer::Params<'stl>>
    Transfer<'stl, T, TXP, RXP>
{
    fn new(
        peri: Peri<'stl, T>,
        tx: dma::Transfer<'stl, TXP>,
        rx: dma::Transfer<'stl, RXP>,
    ) -> Self {
        Self {
            peri,
            tx,
            tx_res: None,
            rx,
            rx_res: None,
            is_finished: false,
        }
    }

    /// Poll the Spi transfer.
    ///
    /// Returns the result when the transfer is complete, or when one of its DMA channels has failed. The transfer is over then:
    /// drop it.
    pub fn try_resolve(&mut self) -> Option<Result<(), Error>> {
        if self.tx_res.is_none() {
            self.tx_res = self.tx.try_resolve();
        }

        if self.rx_res.is_none() {
            self.rx_res = self.rx.try_resolve();
        }

        // Don't wait for the other channel if one has failed: the RX channel would never get all of its bytes
        let result = match (self.tx_res, self.rx_res) {
            (Some(Ok(())), Some(Ok(()))) => Ok(()),
            (Some(Err(_)), Some(Err(_))) => Err(Error::TxRx),
            (Some(Err(_)), _) => Err(Error::Tx),
            (_, Some(Err(_))) => Err(Error::Rx),
            _ => return None,
        };
        Some(result.and(self.finish()))
    }

    /// Wait until the transfer is complete
    #[cfg(feature = "_efemb")]
    async fn wait(mut self) -> Result<(), Error> {
        core::future::poll_fn(|cx| {
            self.tx.register_waker(cx.waker());
            self.rx.register_waker(cx.waker());
            match self.try_resolve() {
                Some(result) => core::task::Poll::Ready(result),
                None => core::task::Poll::Pending,
            }
        })
        .await
    }

    /// Cancel the Spi transfer, and wait until the byte which is being sent is complete
    pub fn cancel(&mut self) {
        // Nothing to do after the end of the transfer, which is when it's dropped
        if !self.is_finished {
            // This only fails if the USART has no clock
            let _ = self.finish();
        }
    }

    /// Stop the DMA channels, and wait until the bus is idle
    ///
    /// The bytes which weren't sent yet are dropped, and so are the ones which were received but not read. The byte which is
    /// being sent is completed first, since the slave could lose count of the bits otherwise.
    fn finish(&mut self) -> Result<(), Error> {
        // Nothing fills the TX buffer any more, and it's emptied before anything else which takes time: if the byte which is
        // being sent ends until then, the next one follows it. This doesn't stop the byte which is being sent (RM 16.3.2.6)
        self.tx.cancel();
        let p = self.peri.regs();
        p.cmd().write(|w| w.set_cleartx(true));
        self.rx.cancel();
        let result = wait_idle(p);
        // The last sample can be later than that (`SMSDELAY`), and `CLEARRX` alone would let its byte through (RM 16.3.2.9)
        p.cmd().write(|w| {
            w.set_rxdis(true);
            w.set_clearrx(true)
        });
        p.cmd().write(|w| w.set_rxen(true));
        self.is_finished = true;
        HfUser::Usart(T::INDEX).stop();
        result
    }
}

impl<'stl, T: Instance, TXP: transfer::Params<'stl>, RXP: transfer::Params<'stl>> Drop
    for Transfer<'stl, T, TXP, RXP>
{
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Spi RX transfer param (the RX buffer)
pub struct RxParam<'stl, W: Word> {
    pub(crate) _read: &'stl mut [W],
}
impl<W: Word> transfer::SealedParams for RxParam<'_, W> {}
impl<'stl, W: Word> transfer::Params<'stl> for RxParam<'stl, W> {}

// Only the length: the DMA is using the buffer
impl<W: Word> core::fmt::Debug for RxParam<'_, W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "RxParam {{ len: {} }}", self._read.len())
    }
}

#[cfg(feature = "defmt")]
impl<W: Word> defmt::Format for RxParam<'_, W> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "RxParam {{ len: {} }}", self._read.len())
    }
}

/// Spi TX transfer param (the TX buffer)
pub struct TxParam<'stl, W: Word> {
    pub(crate) _write: &'stl [W],
}
impl<W: Word> transfer::SealedParams for TxParam<'_, W> {}
impl<'stl, W: Word> transfer::Params<'stl> for TxParam<'stl, W> {}

// Only the length: the DMA is using the buffer
impl<W: Word> core::fmt::Debug for TxParam<'_, W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "TxParam {{ len: {} }}", self._write.len())
    }
}

#[cfg(feature = "defmt")]
impl<W: Word> defmt::Format for TxParam<'_, W> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "TxParam {{ len: {} }}", self._write.len())
    }
}
