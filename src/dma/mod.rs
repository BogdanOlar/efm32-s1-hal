//! Linked Direct Memory Access
//!
//! # Transfer
//!
//! Memory-to-memory transfer
//!
//! If a `Transfer` is dropped while the DMA channel is still active, the transfer
//! is automatically aborted and the channel is stopped.
//!
//! # Priorities
//!
//! When several channels have a request, the one with the lowest number is served first (RM 7.3.6.1). The channel of a
//! driver moves one unit for each request of its peripheral, and then the others get their turn. A transfer in the memory
//! ([`Channel::memory_transfer`]) moves blocks of 32 units: a channel with a lower number is served after the current
//! block, and one with a higher number only when the whole transfer is over. So the channels of a driver which can't wait
//! for that long, such as a UART at a high baud rate, need lower numbers than the ones which copy memory.
//!

pub mod descriptor;
mod irq;

pub use irq::InterruptHandler;
pub mod list;
pub mod transfer;
pub use transfer::Transfer;

#[cfg(feature = "_efemb")]
pub mod efemb;
use crate::{
    Registers, SingleCycleRMW,
    cmu::PeripheralClock,
    dma::{
        descriptor::{Addr, Descriptor, TransferDescriptor, UnitSize},
        transfer::{MemoryParams, Params},
    },
    emu::HfUser,
    interrupt::{self, typelevel::Interrupt as _},
    pac, peripherals,
};
use embassy_hal_internal::Peri;

crate::impl_registers!(Ldma: crate::pac::ldma::Ldma = LDMA);

/// Define the DMA channels of the chip: field of [`Dma`], variant of [`ChannelId`], and number
macro_rules! define_channels {
    ($($field:ident: $id:ident = $number:literal,)+) => {
        /// Number of DMA channels
        const CHANNEL_COUNT: usize = [$($number),+].len();

        /// DMA driver
        ///
        /// Exposes the DMA channels. A driver takes its channels by value: pass `dma.ch0.reborrow()` instead of `dma.ch0`
        /// to get the channel back when the driver is dropped.
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct Dma<'d> {
            $(
                #[doc = concat!("DMA channel ", $number)]
                pub $field: Channel<'d>,
            )+
        }

        impl<'d> Dma<'d> {
            /// The channels, each with its own copy of the singleton
            fn channels(peri: &Peri<'d, peripherals::Ldma>) -> Self {
                Self {
                    $($field: Channel::new(ChannelId::$id, peri),)+
                }
            }
        }

        /// DMA channel identifier
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u8)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub enum ChannelId {
            $(
                #[doc = concat!("Channel ", $number)]
                $id = $number,
            )+
        }

        impl ChannelId {
            /// Get a `ChannelId` from its number, if the chip has this channel
            pub(crate) fn from_u8(val: u8) -> Option<Self> {
                match val {
                    $($number => Some(Self::$id),)+
                    _ => None,
                }
            }
        }
    };
}
crate::chip::dma_channels!(define_channels);

impl ChannelId {
    /// Bit of the channel in the registers which the channels share
    ///
    /// It's for the value of the whole register, since the size of the fields depends on the number of channels.
    const fn mask(self) -> u32 {
        1 << self as u8
    }
}

impl<'d> Dma<'d> {
    /// Initialize DMA, consuming the LDMA peripheral singleton.
    ///
    /// The singleton ([`peripherals::Ldma`], from [`crate::init`]) is consumed so a
    /// second `Dma` on the same peripheral cannot be created. Each channel gets its own
    /// copy of the singleton, to access its registers.
    ///
    /// The `LDMA` interrupt must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], which resolves the
    /// transfers. It is enabled in the NVIC.
    pub fn new(
        peri: Peri<'d, peripherals::Ldma>,
        _irq: impl interrupt::typelevel::Binding<interrupt::typelevel::LDMA, InterruptHandler> + 'static,
    ) -> Self {
        // Enable DMA clock
        PeripheralClock::Ldma.enable();

        // Enable the LDMA error interrupt so transfer errors are detected
        // immediately. Without this, a DMA bus error sets the ERROR flag in
        // LDMA_IF but no interrupt fires (the channel DONE flag is NOT set on
        // error), and the transfer hangs indefinitely.
        // See LDMA reference manual §7.3.5 "Managing Transfer Errors".
        peri.regs().ien().modify(|w| w.set_error(true));

        interrupt::typelevel::LDMA::unpend();
        // SAFETY: the `LDMA` interrupt is bound to `InterruptHandler`
        unsafe { interrupt::typelevel::LDMA::enable() };

        Self::channels(&peri)
    }
}

/// DMA channel singleton
///
/// Each channel holds a copy of the LDMA peripheral singleton, which has no size.
///
/// A driver takes its channels by value. Like a [`Peri`], a channel can be lent instead, with [`Channel::reborrow`]: it can
/// be used again when the driver is dropped.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Channel<'d> {
    peri: Peri<'d, peripherals::Ldma>,
    /// Channel ID
    id: ChannelId,
}

impl<'d> Channel<'d> {
    fn new(id: ChannelId, peri: &Peri<'d, peripherals::Ldma>) -> Self {
        Self {
            // SAFETY: each channel only uses its own registers, and its own bit in the shared ones
            peri: unsafe { peri.clone_unchecked() },
            id,
        }
    }

    /// Lend the channel: the returned one borrows this one, which can be used again afterwards
    ///
    /// ```rust,ignore
    ///     let mut spi = Spi::new(parts, &config, dma.ch0.reborrow(), dma.ch1.reborrow());
    ///     // ..
    ///     drop(spi);
    ///     let transfer = dma.ch0.memory_transfer(src, dst)?;
    /// ```
    pub fn reborrow(&mut self) -> Channel<'_> {
        Channel {
            peri: self.peri.reborrow(),
            id: self.id,
        }
    }

    /// The same channel, without its lifetime
    ///
    /// # Safety
    ///
    /// The returned channel must not be used any more when `'d` ends.
    #[cfg(feature = "_efemb")]
    pub(crate) unsafe fn extend_lifetime(self) -> Channel<'static> {
        Channel {
            // SAFETY: see `Channel::new`. The caller keeps to the lifetime
            peri: unsafe { peripherals::Ldma::steal() },
            id: self.id,
        }
    }
}

impl Channel<'_> {
    /// Registers of this channel. The ones which all the channels share are in `self.peri.regs()`.
    pub(crate) fn regs(&self) -> pac::ldma::Channel {
        self.peri.regs().ch(self.id as usize)
    }

    /// Reset channel to a known state
    pub fn reset(&mut self) {
        self.cancel();

        // The synchronization trigger with the same number. The channels above 7 have none, since there are only 8
        // triggers, for all the channels together.
        let sync_trigger = self.id.mask() & 0xFF;
        // SYNCPRSSETEN and SYNCPRSCLREN
        self.peri
            .regs()
            .ctrl()
            .sc_clear(sync_trigger | (sync_trigger << 8));
        self.peri.regs().sync().sc_clear(sync_trigger);
        self.peri.regs().dbghalt().sc_clear(self.id.mask());
        self.peri.regs().reqdis().sc_clear(self.id.mask());
        self.clear_requests();
        self.set_peripheral_req(ChReqSel::None);

        // TODO: LDMA_CHx_CFG, LDMA_CHx_LOOP
    }

    /// Get the DMA channel ID
    pub fn id(&self) -> ChannelId {
        self.id
    }

    /// Get channel enabled
    pub fn enabled(&self) -> bool {
        self.peri.regs().chen().read().0 & self.id.mask() != 0
    }

    /// Enable the DMA channel: it continues with the descriptor which it holds
    ///
    /// The chip sleeps in EM1 from the moment when a channel is enabled until it's disabled, see [`crate::emu`].
    ///
    /// # Safety
    ///
    /// The descriptor in the channel, and the ones it's linked to, must still be valid. After a transfer was cancelled or
    /// has ended, its buffers are no longer borrowed, but the channel still has their addresses.
    pub unsafe fn enable(&self) {
        HfUser::Dma(self.id as u8).start();
        self.set_chen();
    }

    /// Disable the DMA channel, which pauses its transfer
    pub fn disable(&self) {
        // Before the channel: the interrupt handler would take one which is still marked for one which has failed
        irq::disabled(self.id);
        self.peri.regs().chen().sc_clear(self.id.mask());
        HfUser::Dma(self.id as u8).stop();
    }

    /// Enable the channel, and mark it for the interrupt handler, which finds the channels that have failed with the mark
    fn set_chen(&self) {
        critical_section::with(|cs| {
            self.peri.regs().chen().sc_set(self.id.mask());
            irq::enabled(cs, self.id);
        });
    }

    /// Get channel busy
    pub fn busy(&self) -> bool {
        self.peri.regs().chbusy().read().0 & self.id.mask() != 0
    }

    /// Get channel done
    pub fn done(&self) -> bool {
        self.peri.regs().chdone().read().0 & self.id.mask() != 0
    }

    /// Set channel done
    pub fn set_done(&self, is_done: bool) {
        if is_done {
            self.peri.regs().chdone().sc_set(self.id.mask());
        } else {
            self.peri.regs().chdone().sc_clear(self.id.mask());
        }
    }

    /// Get the channel Peripheral Request selection
    pub fn peripheral_req(&self) -> ChReqSel {
        // # Safety
        //
        // The `LDMA_CHx_REQSEL` can only be written with a safe function from this crate.
        // If the retrieved value is invalid (cannot be converted to `ChReqSel`), then it is reasonable to assume it
        // will have no effect on the peripheral so returning `ChReqSel::None` (the default for `ChReqSel`) makes sense
        let reqsel = self.regs().reqsel().read();
        let raw = ((reqsel.sourcesel().to_bits() as u16) << 4) | reqsel.sigsel() as u16;
        raw.try_into().unwrap_or_default()
    }

    /// Set the channel Peripheral Request selection
    pub fn set_peripheral_req(&self, source: ChReqSel) {
        let raw = source as u16;
        self.regs().reqsel().write(|w| {
            w.set_sigsel((raw & 0xF) as u8);
            w.set_sourcesel(pac::ldma::vals::ChReqselSourcesel::from_bits(
                (raw >> 4) as u8,
            ));
        });
    }

    /// Get channel interrupt enabled
    pub fn ien(&self) -> bool {
        self.peri.regs().ien().read().0 & self.id.mask() != 0
    }

    /// Set channel interrupt enabled
    pub fn set_ien(&self, is_enabled: bool) {
        if is_enabled {
            self.peri.regs().ien().sc_set(self.id.mask());
        } else {
            self.peri.regs().ien().sc_clear(self.id.mask());
        }
    }

    /// Clear the interrupt flag for this channel
    pub fn clear_interrupt_flags(&self) {
        self.peri.regs().ifc().write(|w| w.0 = self.id.mask());
    }

    /// Enable channel halt during debugger breakpoint
    pub fn set_dbg_halt(&self) {
        self.peri.regs().dbghalt().sc_set(self.id.mask());
    }

    /// Get channel loop count value
    pub fn ch_loop(&self) -> u8 {
        self.regs().loop_().read().loopcnt()
    }

    /// Set channel loop count value
    pub fn set_ch_loop(&self, loop_count: u8) {
        self.regs().loop_().write(|w| w.set_loopcnt(loop_count));
    }

    /// Set/clear the ignore single requests flag.
    ///
    /// The channel arbiter will ignore single requests (SREQ) and only respond to multiple requests (REQ) when this bit
    /// is set.
    pub fn set_ignore_single_req(&self, is_ignored: bool) {
        self.regs().ctrl().modify(|w| w.set_ignoresreq(is_ignored));
    }

    /// Start the DMA transfer by executing the Transfer LINK Descriptor written to the DMA Channel
    ///
    /// This which will trigger loading the first descriptor in the descriptor list whose address is in the LINK
    /// register
    ///
    /// # Safety
    ///
    /// The caller is responsible for ensuring the descriptor is valid (addresses point
    /// to accessible memory, transfer size does not exceed buffer bounds, link (if it exists) points to a valid
    /// descriptor list, etc).
    pub unsafe fn link_load(&self) {
        // This also enables the channel (RM 7.6.11)
        critical_section::with(|cs| {
            self.peri.regs().linkload().write(|w| w.0 = self.id.mask());
            irq::enabled(cs, self.id);
        });
    }

    /// Write a descriptor to the channel DMA descriptor registers.
    ///
    ///
    /// # Safety
    ///
    /// The caller is responsible for ensuring the descriptor is valid (addresses point
    /// to accessible memory, transfer size does not exceed buffer bounds, link (if it exists) points to a valid
    /// descriptor list, etc).
    ///
    pub unsafe fn set_descriptor(&self, desc: TransferDescriptor) {
        let raw = desc.into_inner().raw;
        let regs = self.regs();
        regs.ctrl().write(|w| w.0 = raw[Descriptor::INDEX_CTRL]);
        regs.src().write_value(raw[Descriptor::INDEX_SRC]);
        regs.dst().write_value(raw[Descriptor::INDEX_DST]);
        regs.link().write(|w| w.0 = raw[Descriptor::INDEX_LINK]);
    }

    /// Enable a DMA transfer and optionally (software) trigger it.
    ///
    /// NOTE: This will cancel any ongoing transfers. You can use [`Channel::enabled()`] to determine if a transfer
    ///       is ongoing.
    ///
    /// Call [`Channel::cancel`] when the transfer is done. The chip can't enter EM2 or EM3 before that, see [`crate::emu`].
    ///
    /// # Safety
    ///
    /// The user must ensure that the given [`TransferDescriptor`] and the linked descriptor list it may point to is not
    /// unsafe. The [`crate::dma::list`] module offers a descriptor list builder [`crate::dma::list::List`] which
    /// helps with safety but it can't guarantee that the linked descriptors point to valid memory, or that the
    /// underlying list storage has appropriate lifetime relative to the DMA transfer lifetime.
    pub unsafe fn raw_transfer(&mut self, desc: &TransferDescriptor, with_sw_trigger: bool) {
        // cancel any on-going transfers
        self.cancel();

        // Have the interrupt handler report this transfer's result
        irq::arm(self.id());

        unsafe { self.start(desc, with_sw_trigger) };
    }

    /// Start a transfer for the driver of a peripheral
    ///
    /// The channel keeps the chip in EM1 until it's stopped, see [`Channel::enable`]. With `with_interrupt`, the interrupt
    /// handler reports the end of the transfer and wakes up the task. Without, only [`Transfer::try_resolve`] finds it,
    /// which is enough for a channel that is done before another one of the same driver. A transfer which fails is
    /// reported either way.
    pub(crate) fn peripheral_transfer<'tl, P: Params<'tl>>(
        &'tl mut self,
        desc: &TransferDescriptor,
        with_sw_trigger: bool,
        with_interrupt: bool,
        params: P,
    ) -> Transfer<'tl, P> {
        // cancel any on-going transfers
        self.cancel();

        // Have the interrupt handler report this transfer's result
        irq::arm(self.id());

        // SAFETY: the driver has built the descriptor, and `params` borrows its buffers for the transfer
        unsafe { self.set_descriptor(*desc) };
        self.set_ien(with_interrupt);
        // SAFETY: the same
        unsafe { self.enable() };
        if with_sw_trigger {
            self.peri.regs().swreq().write(|w| w.0 = self.id.mask());
        }

        Transfer::new(self.reborrow(), params)
    }

    /// Method used by DMA-compatible peripherals to do zero-sized transfers.
    ///
    /// Compared to the `peripheral_transfer` method, this does not actually start the DMA transfer, and therefore the
    /// corresponding DMA irq will not fire. Instead it just sets the Ok transfer result of the channel, so
    /// that the transfer will resolve successfuly on the first poll with [`Transfer::try_resolve()`]
    pub(crate) fn dummy_peripheral_transfer<'tl, P: Params<'tl>>(
        &'tl mut self,
        params: P,
    ) -> Result<Transfer<'tl, P>, Error> {
        // cancel any on-going transfers
        self.cancel();

        // Set the "Done" token
        critical_section::with(|cs| {
            irq::irq_ch_set(cs, self.id, Some(Ok(())));
        });

        Ok(Transfer::new(self.reborrow(), params))
    }

    /// Start a memory-to-memory DMA transfer.
    ///
    /// If a linked descriptor list is needed, then the `dst` is used as storage. This allows transfers of any length.
    ///
    /// The transfer moves blocks of 32 units. A channel with a lower number, which has the higher priority, is served
    /// between two of them, and a channel with a higher number only when the whole transfer is over, see the
    /// [module documentation](self#priorities).
    ///
    /// The returned [`Transfer`] token takes a mutable reference to the channel,
    /// preventing its use while the transfer is ongoing.
    ///
    /// If the `Transfer` is dropped while the DMA channel is still active, then the transfer is canceled leaving
    /// the contents of `dst` in an undefined state (it may contain parts of the linked descriptor list).
    ///
    /// Only drop the transfer _after_ resolving it.
    /// See [`Transfer::try_resolve()`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::BufferSizeMismatch`] if `src` and `dst` have different lengths.
    ///
    /// # Examples
    ///
    /// Scoped:
    ///
    /// ```rust,ignore
    ///     let transfer_result = {
    ///         let mut transfer = ch.memory_transfer(src, dst)?;
    ///         loop {
    ///             if let Some(res) = transfer.try_resolve() {
    ///                 break res;
    ///             }
    ///         }
    ///     };
    ///     // `ch`, `src` and `dst` can now be used again
    /// ```
    /// Or with manual drop:
    ///
    /// ```rust,ignore
    ///     let mut transfer = ch.memory_transfer(src, dst)?;
    ///     let transfer_result = loop {
    ///         if let Some(res) = transfer.try_resolve() {
    ///             break res;
    ///         }
    ///     };
    ///
    ///     drop(transfer);
    ///     // `ch`, `src` and `dst` can now be used again
    /// ```
    pub fn memory_transfer<'tl, W: Word>(
        &'tl mut self,
        src: &'tl [W],
        dst: &'tl mut [W],
    ) -> Result<Transfer<'tl, MemoryParams<'tl, W>>, Error> {
        self.cancel();

        match Self::m2m_descriptors(src, dst)? {
            Some(first_descriptor) => {
                // Have the interrupt handler report this transfer's result
                irq::arm(self.id());

                // Start the transfer. The descriptor was built safely by `m2m_descriptors`.
                unsafe { self.start(&first_descriptor, true) };
            }
            // Handle 0 sized transfers: set a dummy success token and skip hardware setup
            None => critical_section::with(|cs| irq::irq_ch_set(cs, self.id(), Some(Ok(())))),
        }

        Ok(Transfer::new(self.reborrow(), MemoryParams { src, dst }))
    }

    /// Build the descriptors of a memory-to-memory transfer.
    ///
    /// Returns the first descriptor (to be written to the channel registers), which links to the rest of the
    /// descriptor list (if any), built at the end of `dst`. Returns `None` for a 0 sized transfer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::BufferSizeMismatch`] if `src` and `dst` have different lengths.
    fn m2m_descriptors<W: Word>(
        src: &[W],
        dst: &mut [W],
    ) -> Result<Option<TransferDescriptor>, Error> {
        let first_descriptor = Self::m2m_descriptor_list(src, dst)?;
        // make sure all linked descriptors have been written before proceeding
        cortex_m::asm::dsb();
        Ok(first_descriptor)
    }

    /// [`Self::m2m_descriptors`], without waiting until the descriptors are in the memory
    fn m2m_descriptor_list<W: Word>(
        src: &[W],
        dst: &mut [W],
    ) -> Result<Option<TransferDescriptor>, Error> {
        if src.len() != dst.len() {
            return Err(Error::BufferSizeMismatch);
        }

        let byte_count = core::mem::size_of_val(src);
        if byte_count == 0 {
            return Ok(None);
        }

        // The largest unit which the addresses and the size allow
        let (src_addr, dst_addr) = (src.as_ptr().addr(), dst.as_ptr().addr());
        let fits = |size: usize| {
            src_addr.is_multiple_of(size)
                && dst_addr.is_multiple_of(size)
                && byte_count.is_multiple_of(size)
        };
        let unit = if fits(size_of::<u32>()) {
            UnitSize::Word
        } else if fits(size_of::<u16>()) {
            UnitSize::Halfword
        } else {
            UnitSize::Byte
        };

        // The size is a multiple of the unit, which was chosen for that
        let unit_byte_size = 1 << unit as u8;
        let total_units = byte_count / unit_byte_size;

        let arr_end = dst_addr + byte_count;
        let aligned_end_addr = arr_end - (arr_end % align_of::<Descriptor>());

        let last_descr_addr = aligned_end_addr - size_of::<Descriptor>();
        // A whole number: the end of the buffer is aligned to the unit, and a descriptor to 4 bytes
        let last_chunk_min_units = (arr_end - last_descr_addr) / unit_byte_size;

        let descr_count = total_units.div_ceil(Descriptor::MAX_TRANSFER_UNITS);

        // First descriptor will be written to DMA channel register, not to the descriptor list
        let linked_list_count = descr_count - 1;
        let linked_list_start_addr =
            aligned_end_addr - (linked_list_count * size_of::<Descriptor>());
        // Create the descriptor list at the end of the destination buffer. Its pointer comes from the one of the buffer: one
        // which is made from the address alone may not be used for this memory. `dst` isn't used again while the list is.
        let descriptor_list: &mut [Descriptor] = match linked_list_count {
            // A short buffer can begin after the aligned address
            0 => &mut [],
            // SAFETY: the list is inside the buffer, which is far longer: 16 bytes for each 2048 units of it. Its address is
            // a multiple of 4, and every value of the bytes is a valid descriptor
            _ => unsafe {
                core::slice::from_raw_parts_mut(
                    dst.as_mut_ptr()
                        .byte_add(linked_list_start_addr - dst_addr)
                        .cast::<Descriptor>(),
                    linked_list_count,
                )
            },
        };

        build_m2m_descriptors(
            src_addr,
            dst_addr,
            total_units,
            last_chunk_min_units,
            descriptor_list,
            unit,
        )
        .map(Some)
    }

    /// Take the result of the last [`Channel::raw_transfer`], once
    ///
    /// Only transfers which have failed have one, and the ones whose last descriptor sets the interrupt flag when it's done.
    #[cfg(feature = "_efemb")]
    pub(crate) fn take_result(&self) -> Option<Result<(), Error>> {
        critical_section::with(|cs| irq::irq_ch_take(cs, self.id))
    }

    /// Cancel any on-going transfer
    pub fn cancel(&mut self) {
        self.stop();

        // Stop reporting this channel's results, and drop any pending result
        irq::disarm(self.id);
        critical_section::with(|cs| {
            let _ = irq::irq_ch_take(cs, self.id);
        });
    }

    /// Enable the DMA transfer by executing the `TransferDescriptor` written to the DMA Channel, and software-trigger
    /// it if `with_sw_trigger` is set.
    ///
    /// If a descriptor list is linked, it will be executed after the `TransferDescriptor` has finished
    unsafe fn start(&mut self, desc: &TransferDescriptor, with_sw_trigger: bool) {
        unsafe { self.set_descriptor(*desc) };
        self.set_ien(true);
        unsafe { self.enable() };
        if with_sw_trigger {
            self.peri.regs().swreq().write(|w| w.0 = self.id.mask());
        }
    }

    /// Let the chip enter EM2 and EM3 during a transfer, for a peripheral which works there
    #[cfg(feature = "_efemb")]
    pub(crate) fn allow_deep_sleep(&self) {
        HfUser::Dma(self.id as u8).stop();
    }

    /// Start the transfer of [`Channel::set_descriptor`] right away. There is only an interrupt when it's done after
    /// `Channel::notify`. With `needs_em1`, the channel keeps the chip in EM1 until [`Channel::stop`], as every channel
    /// does whose peripheral doesn't work in EM2.
    #[cfg(feature = "_efemb")]
    pub(crate) fn start_now(&mut self, needs_em1: bool) {
        // The channel may have registered a request for a byte which the CPU has taken
        self.clear_requests();
        self.set_chen();
        // After the start, which is in a hurry: bytes keep on arriving. The CPU can't sleep before this
        if needs_em1 {
            HfUser::Dma(self.id as u8).start();
        }
    }

    /// Disable the DMA transfer.
    pub(crate) fn stop(&mut self) {
        self.set_ien(false);
        self.clear_interrupt_flags();
        self.disable();
        // The transfer of a unit which has already begun still ends
        while self.busy() {}
        self.set_done(false);
        // A disabled channel keeps a request which it has already registered (RM 7.6.12). The next transfer would start with
        // it, and read a byte which isn't there.
        self.clear_requests();
    }

    /// Clear the requests which the channel has registered
    fn clear_requests(&self) {
        self.peri.regs().reqclear().write(|w| w.0 = self.id.mask());
    }
}

/// Define the peripheral requests of the chip: variant of [`ChReqSel`], peripheral and signal, and their numbers
macro_rules! define_requests {
    ($($name:ident $doc:literal = $source:literal, $signal:literal;)+) => {
        /// Channel Peripheral Request Select
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
        #[repr(u16)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub enum ChReqSel {
            /// No source selected
            #[default]
            None = 0,
            $(
                #[doc = $doc]
                $name = ($source << 4) | $signal,
            )+
        }

        impl TryFrom<u16> for ChReqSel {
            type Error = Error;

            fn try_from(value: u16) -> Result<Self, Self::Error> {
                match value {
                    0 => Ok(Self::None),
                    $(value if value == Self::$name as u16 => Ok(Self::$name),)+
                    _ => Err(Error::InvalidMMIO),
                }
            }
        }
    };
}
crate::chip::dma_requests!(define_requests);

/// A type which the DMA can write to: the elements of the buffers of a transfer
///
/// Implemented for the integers and their arrays. It can't be implemented outside of this crate.
#[allow(private_bounds)]
pub trait Word: SealedWord {}

/// # Safety
///
/// Every bit pattern must be a valid value of the type. This excludes `bool`, `char`, most enums, references, and the
/// structs which contain one of them. Padding is allowed.
pub(crate) unsafe trait SealedWord: Copy + 'static {}

/// Implement [`Word`]
macro_rules! impl_word {
    ($($type:ty),+) => {
        $(
            // SAFETY: every bit pattern is a valid integer
            unsafe impl SealedWord for $type {}
            impl Word for $type {}
        )+
    };
}
impl_word!(u8, i8, u16, i16, u32, i32, u64, i64);

// SAFETY: every bit pattern is valid for each of the elements, and an array has nothing else
unsafe impl<W: Word, const N: usize> SealedWord for [W; N] {}
impl<W: Word, const N: usize> Word for [W; N] {}

/// DMA Error
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// The value in a DMA MMIO register is invalid
    InvalidMMIO,
    /// Invalid transfer size (e.g. transfer size is `0`)
    InvalidTransferSize,
    /// DMA transfer failed
    Transfer,
    /// Descriptor list is invalid (e.g empty)
    InvalidDescriptorList,
    /// Descriptor list overflowed
    DescriptorListOverflow,
    /// Source and destination buffers have different lengths
    BufferSizeMismatch,
}

/// Units which a memory-to-memory transfer moves before the DMA looks at the requests of the other channels again
///
/// A channel with a higher priority waits for one such block at most: about 150 cycles of the core clock, for a source in
/// a flash with wait states, which takes 4.5 cycles for each unit. With [`descriptor::BlockSize::All`] it waited for a
/// whole descriptor, up to 8400 cycles. The pauses between the blocks cost 2 to 4 % of the time, and twice as much with
/// blocks of 16 units (measured on the EFM32PG1B and the EFM32GG11B). The blocks need the request mode `All`: one request
/// would only move one of them otherwise.
const M2M_BLOCK: descriptor::BlockSize = descriptor::BlockSize::Unit32;

/// Build the first transfer descriptor, and any necessary linked descriptors for a memory-to-memory transfer
fn build_m2m_descriptors(
    src_addr: usize,
    dst_addr: usize,
    total_units: usize,
    last_chunk_min_units: usize,
    descriptor_list: &mut [Descriptor],
    unit: UnitSize,
) -> Result<TransferDescriptor, Error> {
    let mut remaining_units = total_units;

    // Create first descriptor
    let first_descr_units = if remaining_units > Descriptor::MAX_TRANSFER_UNITS {
        Descriptor::MAX_TRANSFER_UNITS.min(remaining_units - last_chunk_min_units)
    } else {
        remaining_units
    };
    remaining_units -= first_descr_units;

    let first_descriptor = {
        let mut descr_builder = TransferDescriptor::new(
            Addr::Absolute(src_addr),
            Addr::Absolute(dst_addr),
            first_descr_units.try_into()?,
            unit,
        )
        .with_struct_req(true)
        .with_req_mode_all(true)
        .with_block_size(M2M_BLOCK);

        if remaining_units > 0 {
            descr_builder =
                descr_builder.with_link(Addr::Absolute(descriptor_list.as_ptr().addr()), true);
        }

        descr_builder
    };

    // Fill in the linked descriptors
    let descriptor_list_count = descriptor_list.len();
    for (i, ser_descr) in descriptor_list.iter_mut().enumerate() {
        let is_last = i == (descriptor_list_count - 1);

        let descr_units = if is_last {
            remaining_units
        } else {
            Descriptor::MAX_TRANSFER_UNITS.min(remaining_units - last_chunk_min_units)
        };

        let addr_offset = (total_units - remaining_units) * unit.byte_count();

        let mut transfer_descr = TransferDescriptor::new(
            Addr::Absolute(src_addr + addr_offset),
            Addr::Absolute(dst_addr + addr_offset),
            descr_units.try_into()?,
            unit,
        )
        .with_struct_req(true)
        .with_req_mode_all(true)
        .with_block_size(M2M_BLOCK);

        if !is_last {
            transfer_descr = transfer_descr.with_link(Addr::Relative(1), true);
        }

        *ser_descr = transfer_descr.into_inner();
        remaining_units -= descr_units;
    }
    if remaining_units != 0 {
        return Err(Error::InvalidTransferSize);
    }

    Ok(first_descriptor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `XFERCNT`, `SRC`, `DST` and `LINK` of a descriptor
    fn fields(descriptor: &Descriptor) -> (usize, u32, u32, u32) {
        let [ctrl, src, dst, link] = descriptor.raw;
        ((ctrl >> 4 & 0x7FF) as usize + 1, src, dst, link)
    }

    /// The descriptors of a copy, as (units, source, destination, link): the one for the registers of the channel, and the
    /// ones which it has put into the end of `dst`
    fn descriptors<W: Word>(src: &[W], dst: &mut [W]) -> Vec<(usize, u32, u32, u32)> {
        let first = Channel::m2m_descriptor_list(src, dst).unwrap().unwrap();
        let mut all = vec![fields(&first.into_inner())];

        let count = size_of_val(src).div_ceil(Descriptor::MAX_TRANSFER_UNITS * size_of::<W>()) - 1;
        let end = dst.as_ptr_range().end.addr();
        let list = end - end % 4 - count * size_of::<Descriptor>();
        assert!(count == 0 || list >= dst.as_ptr().addr());
        let offset = list.wrapping_sub(dst.as_ptr().addr());
        for index in 0..count {
            // SAFETY: inside the buffer, see the check above
            let descriptor = unsafe {
                dst.as_ptr()
                    .byte_add(offset + index * size_of::<Descriptor>())
                    .cast::<Descriptor>()
                    .read_unaligned()
            };
            all.push(fields(&descriptor));
        }
        all
    }

    /// Each descriptor moves up to 2048 units, and links to the next one. All but the first one are in the end of the
    /// destination, where the last one overwrites them, itself included: it's in the registers of the channel by then.
    #[test]
    fn copy_descriptors_of_words() {
        const WORDS: usize = 5000;
        let src = vec![0u32; WORDS];
        let mut dst = vec![0u32; WORDS];
        let (from, to) = (src.as_ptr().addr() as u32, dst.as_ptr().addr() as u32);
        let list = to + (WORDS as u32 - 8) * 4;

        // An absolute link to the list, then a relative one to the next descriptor, and none
        assert_eq!(
            descriptors(&src, &mut dst),
            [
                (2048, from, to, list | 0b10),
                (2048, from + 2048 * 4, to + 2048 * 4, 16 | 0b11),
                (904, from + 4096 * 4, to + 4096 * 4, 0),
            ]
        );
    }

    /// Bytes at an odd address: the list is at the last address before the end which is a multiple of 4, and the last
    /// descriptor moves at least the bytes from itself on
    #[test]
    fn copy_descriptors_of_bytes() {
        // The last descriptor alone would only have 3 bytes left
        const BYTES: usize = 2 * 2048 + 3;
        let src = vec![0u8; BYTES + 4];
        let mut dst = vec![0u32; BYTES / 4 + 2];
        for shift in 0..4 {
            let src = &src[shift..shift + BYTES];
            let dst = &mut bytemuck_bytes(&mut dst)[shift..shift + BYTES];
            let (from, to) = (src.as_ptr().addr(), dst.as_ptr().addr());
            let end = to + BYTES;
            let list = end - end % 4 - 2 * 16;
            let last = end - (list + 16);

            let all = descriptors(src, dst);
            let units: Vec<_> = all.iter().map(|descriptor| descriptor.0).collect();
            assert_eq!(units, [2048, BYTES - 2048 - last, last]);
            assert!((16..20).contains(&last));
            assert_eq!(all[0].3, list as u32 | 0b10);
            assert_eq!(all[1].3, 16 | 0b11);
            assert_eq!(all[2].3, 0);
            let mut offset = 0;
            for (units, source, destination, _) in all {
                assert_eq!(source, (from + offset) as u32);
                assert_eq!(destination, (to + offset) as u32);
                offset += units;
            }
        }
    }

    /// The bytes of words
    fn bytemuck_bytes(words: &mut [u32]) -> &mut [u8] {
        // SAFETY: the same memory, and every value is a valid byte
        unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), size_of_val(words)) }
    }

    /// A copy which fits into one descriptor needs no list, also if the buffer is shorter than a descriptor
    #[test]
    fn copy_descriptors_of_short_buffers() {
        let src = [0u8; 2048];
        let mut dst = [0u8; 2048];
        for length in [1, 2, 3, 5, 16, 2047, 2048] {
            for shift in 0..4.min(2048 - length + 1) {
                let src = &src[shift..shift + length];
                let dst = &mut dst[shift..shift + length];
                let (from, to) = (src.as_ptr().addr(), dst.as_ptr().addr());
                // In the largest units which the addresses and the length allow
                let unit = [4, 2, 1]
                    .into_iter()
                    .find(|unit| from % unit == 0 && to % unit == 0 && length % unit == 0)
                    .unwrap();
                assert_eq!(
                    descriptors(src, dst),
                    [(length / unit, from as u32, to as u32, 0)]
                );
            }
        }

        let nothing: [u16; 0] = [];
        assert!(matches!(
            Channel::m2m_descriptor_list(&nothing, &mut []),
            Ok(None)
        ));
        assert!(matches!(
            Channel::m2m_descriptor_list(&[0u8; 2], &mut [0u8; 3]),
            Err(Error::BufferSizeMismatch)
        ));
    }
}
