//! Descriptor list and the Descriptor types which can be used with it
//!

use crate::dma::{
    Channel, Error,
    descriptor::{
        Addr, AddrInc, AddrMode, Descriptor, ImmediateDescriptor, LoopTransferDescriptor,
        StructType, SyncDescriptor, TransferCount, TransferDescriptor, UnitSize,
    },
};
use cortex_m::asm;

/// Descriptor list
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DescList<'a> {
    prev: Option<ListDescriptor>,
    descriptors: &'a mut [Descriptor],
    index: usize,
}

impl<'a> DescList<'a> {
    /// Create a new Descriptor List using the given `descriptors` storage
    /// This constructor will reset `descriptors` to default
    pub fn new(descriptors: &'a mut [Descriptor]) -> Self {
        descriptors.fill(Descriptor::default());
        Self {
            prev: None,
            descriptors,
            index: usize::default(),
        }
    }

    /// Convenience method to [`DescList::push()`] [`TransferDescriptor`] to the descriptor list
    pub fn push_transfer(&mut self, desc_bld: TransferDescriptor) -> Result<(), Error> {
        self.push(desc_bld)
    }

    /// Convenience method to [`DescList::push()`] [`LoopTransferDescriptor`] to the descriptor list
    pub fn push_loop(&mut self, desc_bld: LoopTransferDescriptor) -> Result<(), Error> {
        self.push(desc_bld)
    }

    /// Convenience method to [`DescList::push()`] [`SyncDescriptor`] to the descriptor list
    pub fn push_sync(&mut self, desc_bld: SyncDescriptor) -> Result<(), Error> {
        self.push(desc_bld)
    }

    /// Convenience method to [`DescList::push()`] [`ImmediateDescriptor`] to the descriptor list
    pub fn push_immediate(&mut self, desc_bld: ImmediateDescriptor) -> Result<(), Error> {
        self.push(desc_bld)
    }

    /// Add the given descriptor to the list
    pub fn push<T>(&mut self, desc_bld: T) -> Result<(), Error>
    where
        T: Into<ListDescriptor> + Copy,
    {
        let desc = self
            .descriptors
            .get_mut(self.index)
            .ok_or(Error::DescriptorListOverflow)?;

        *desc = match desc_bld.into() {
            ListDescriptor::Transfer(desc_bld) => desc_bld.into_inner(),
            ListDescriptor::LoopTransfer(desc_bld) => desc_bld.into_inner(),
            ListDescriptor::Sync(desc_bld) => desc_bld.into_inner(),
            ListDescriptor::Immediate(desc_bld) => desc_bld.into_inner(),
        };

        self.index += 1;
        self.prev = Some(desc_bld.into());

        Ok(())
    }

    /// Convenience method to [`DescList::push_linked()`] [`TransferDescriptor`] to the descriptor list
    pub fn push_transfer_linked(&mut self, desc_bld: TransferDescriptor) -> Result<(), Error> {
        self.push_linked(desc_bld)
    }

    /// Convenience method to [`DescList::push_linked()`] [`LoopTransferDescriptor`] to the descriptor list
    pub fn push_loop_linked(&mut self, desc_bld: LoopTransferDescriptor) -> Result<(), Error> {
        self.push_linked(desc_bld)
    }

    /// Convenience method to [`DescList::push_linked()`] [`SyncDescriptor`] to the descriptor list
    pub fn push_sync_linked(&mut self, desc_bld: SyncDescriptor) -> Result<(), Error> {
        self.push_linked(desc_bld)
    }

    /// Convenience method to [`DescList::push_linked()`] [`ImmediateDescriptor`] to the descriptor list
    pub fn push_immediate_linked(&mut self, desc_bld: ImmediateDescriptor) -> Result<(), Error> {
        self.push_linked(desc_bld)
    }

    /// Add the given descriptor to the list, and link it to the previous descriptor
    pub fn push_linked<T>(&mut self, desc_bld: T) -> Result<(), Error>
    where
        T: Into<ListDescriptor> + Copy,
    {
        // Modify the previous descriptor (if it exists) to link to the current descriptor in the list
        if let Some(prev_list_desc) = self.prev.take()
            && let Some(prev_desc) = self.descriptors.get_mut(self.index - 1)
        {
            *prev_desc = match prev_list_desc {
                ListDescriptor::Transfer(transfer_desc) => transfer_desc
                    .with_link(Addr::Relative(1), true)
                    .into_inner(),
                ListDescriptor::LoopTransfer(loop_transfer_desc) => {
                    loop_transfer_desc.with_link(true).into_inner()
                }
                ListDescriptor::Sync(sync_desc) => {
                    sync_desc.with_link(Addr::Relative(1), true).into_inner()
                }
                ListDescriptor::Immediate(immediate_desc) => immediate_desc
                    .with_link(Addr::Relative(1), true)
                    .into_inner(),
            };
        }

        self.push(desc_bld)
    }

    /// Finalize the descriptor list and link it to the given Transfer descriptor
    ///
    /// NOTE: if the last added descriptor is a `LoopTransferDescriptor` and the finalize mode is `DoneIFS`, then the
    ///       done IRQ will fire on each loop completion. Usually, that's probably not what you want, so maybe add
    ///       another non-loop transfer descriptor to trigger the DONE interrupt
    #[must_use]
    pub fn into_transfer_descriptor(
        mut self,
        mut transfer_descriptor: TransferDescriptor,
        mode: FinMode,
    ) -> TransferDescriptor {
        if self.finalize(mode).is_ok() {
            transfer_descriptor = transfer_descriptor
                .with_link(Addr::Absolute(self.descriptors.as_ptr().addr()), true);
        } else {
            transfer_descriptor = transfer_descriptor
                .with_done_ifs(true)
                .with_link(Addr::Absolute(0), false);
        }

        transfer_descriptor
    }

    /// Finalize the descriptor list and return a Transfer Link descriptor which can be written to the DMA Channel regs
    ///
    /// NOTE: if the last added descriptor is a [`LoopTransferDescriptor`] and the finalize mode is [`FinMode::DoneIFS`]
    ///       , then the done IRQ will fire on each loop completion. Usually, that's probably not what you want, so
    ///       maybe add another non-loop transfer descriptor to trigger the DONE interrupt
    ///
    /// # Errors
    ///
    /// This returns an `Error::InvalidDescriptorList` if the list is empty. Makes no sense to use a Link Descriptor
    /// which links to an empty list.
    pub fn try_into_link_descriptor(mut self, mode: FinMode) -> Result<TransferDescriptor, Error> {
        self.finalize(mode)?;
        let mut descr = Descriptor::const_default();
        descr.struct_type_set(StructType::Transfer);
        descr.link_mode_set(AddrMode::Absolute);
        descr.link_addr_set(self.descriptors.as_ptr().addr() >> 2);
        descr.link_set(true);

        Ok(TransferDescriptor { descr })
    }

    /// Number of descriptors in the list
    pub fn len(&self) -> usize {
        self.index
    }

    /// Check if the descriptor list is empty
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Set the Done Interrupt-Flag-Set on the last descriptor in the list
    ///
    /// # Errors
    ///
    /// If the list is empty, `Error::InvalidDescriptorList` is returned
    fn finalize(&mut self, mode: FinMode) -> Result<(), Error> {
        if let Some(prev_list_desc) = self.prev.take() {
            if let Some(prev_desc) = self.descriptors.get_mut(self.index - 1) {
                match mode {
                    FinMode::None => {}
                    FinMode::DoneIFS => {
                        *prev_desc = match prev_list_desc {
                            ListDescriptor::Transfer(transfer_descriptor) => {
                                transfer_descriptor.with_done_ifs(true).into()
                            }
                            ListDescriptor::LoopTransfer(loop_transfer_descriptor) => {
                                loop_transfer_descriptor.with_loop_done_ifs(true).into()
                            }
                            ListDescriptor::Sync(sync_descriptor) => {
                                sync_descriptor.with_done_ifs(true).into()
                            }
                            ListDescriptor::Immediate(immediate_descriptor) => {
                                immediate_descriptor.with_done_ifs(true).into()
                            }
                        };

                        asm::dsb();
                    }
                }

                return Ok(());
            } else {
                // `self.prev` is always an index of `self.descriptors`, so this doesn't happen
                return Err(Error::InvalidDescriptorList);
            }
        }

        // List is empty
        Err(Error::InvalidDescriptorList)
    }
}

/// Wrapper for all Descriptor types which can be pushed to a [`DescList`]
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ListDescriptor {
    /// [`TransferDescriptor`]
    Transfer(TransferDescriptor),
    /// [`LoopTransferDescriptor`]
    LoopTransfer(LoopTransferDescriptor),
    /// [`SyncDescriptor`]
    Sync(SyncDescriptor),
    /// [`ImmediateDescriptor`]
    Immediate(ImmediateDescriptor),
}

impl From<TransferDescriptor> for ListDescriptor {
    fn from(value: TransferDescriptor) -> Self {
        Self::Transfer(value)
    }
}

impl From<LoopTransferDescriptor> for ListDescriptor {
    fn from(value: LoopTransferDescriptor) -> Self {
        Self::LoopTransfer(value)
    }
}

impl From<SyncDescriptor> for ListDescriptor {
    fn from(value: SyncDescriptor) -> Self {
        Self::Sync(value)
    }
}

impl From<ImmediateDescriptor> for ListDescriptor {
    fn from(value: ImmediateDescriptor) -> Self {
        Self::Immediate(value)
    }
}

/// Descriptor list finalize mode
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FinMode {
    /// No action
    None,
    /// Add the done interrupt flag set to the last descriptor in the list
    DoneIFS,
}

/// Target address for helper functions `reduced()` and `extended()`
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) enum TargetAddr {
    /// Use given absolute address and don't increment it
    Fixed(usize),
    /// Use given absolute address and increment it by 1 unit on each copy
    IncrementOne(usize),
}

/// The first and the last descriptor of a list, which its loop doesn't repeat
const NON_LOOP_TRANSFER_COUNT: usize = 2;
/// Most descriptors which the lists of [`reduced`] and [`extended`] can stand for: `LOOPCNT` has 8 bits, and the loop runs
/// once more than its value
const MAX_TRANSFER_COUNT: usize = u8::MAX as usize + 1 + NON_LOOP_TRANSFER_COUNT;
/// Most units which [`reduced`] and [`extended`] can transfer
pub(crate) const MAX_UNITS: usize = MAX_TRANSFER_COUNT * Descriptor::MAX_TRANSFER_UNITS;

/// Construct the `TransferDescriptor` for a given number of DMA units. The returned descriptor is meant to be written
/// directly to the DMA Channel registers.
///
/// If necessary, we'll use the DMA Channel loop counter to repeatedly execute a `LoopTransferDescriptor` and a separate
/// `TransferDescriptor` to end the DMA copy and set the Interrupt Done Flag. This is "reduced" because the linked
/// descriptor list does not need an `ImmediateDescriptor` to write the loop count since the counter is written directly
/// to the DMA Channel at the beginning of the DMA Transfer
///
/// **DMA Channel registers**:
///     - `TransferDescriptor`
///     - loop count written to the DMA Channel `LDMA_CHx_LOOP` register if necessary
///
/// **Descriptor list**:
///     - `LoopTransferDescriptor` -> `TransferDescriptor`
///
/// # `ignore_sreq` (Errata USART_E203 workaround)
///
/// When `ignore_sreq` is `true`, the IGNORESREQ bit is set on all transfer and loop
/// transfer descriptors built by this function. This makes the LDMA ignore single
/// requests (SREQ) and only service the channel on multiple requests (REQ) — i.e.,
/// the LDMA fills the peripheral FIFO only when it is empty rather than on every
/// byte of free space.
///
/// This is part of the workaround for errata USART_E203: in synchronous mode, if
/// the TX DMA is serviced too frequently it can starve the RX DMA, causing the
/// USART RX FIFO to overflow and received data to be dropped. Callers should set
/// `ignore_sreq = true` for TX descriptors and `false` for RX descriptors.
pub(crate) fn reduced(
    channel: &Channel<'_>,
    src: TargetAddr,
    dst: TargetAddr,
    unit: UnitSize,
    unit_count: usize,
    ignore_sreq: bool,
    desc_list: &mut DescList,
) -> Result<TransferDescriptor, Error> {
    let transfer_count = unit_count.div_ceil(Descriptor::MAX_TRANSFER_UNITS);

    if transfer_count > MAX_TRANSFER_COUNT {
        return Err(Error::InvalidTransferSize);
    }

    let (src_addr, src_addr_inc) = match src {
        TargetAddr::Fixed(addr) => (addr, AddrInc::None),
        TargetAddr::IncrementOne(addr) => (addr, AddrInc::One),
    };

    let (dst_addr, dst_addr_inc) = match dst {
        TargetAddr::Fixed(addr) => (addr, AddrInc::None),
        TargetAddr::IncrementOne(addr) => (addr, AddrInc::One),
    };

    if transfer_count > 1 {
        let loop_count = transfer_count.saturating_sub(NON_LOOP_TRANSFER_COUNT);

        if loop_count > 0 {
            // Write DMA channel loop count
            channel
                .regs()
                .loop_()
                .write(|w| w.set_loopcnt((loop_count - 1) as u8));

            let mut loop_desc = LoopTransferDescriptor::new(
                Addr::Relative(0),
                Addr::Relative(0),
                TransferCount::MAX,
                Addr::Relative(0),
                unit,
            )
            .with_src_inc(src_addr_inc)
            .with_dst_inc(dst_addr_inc);
            if ignore_sreq {
                loop_desc = loop_desc.with_ignore_single_requests();
            }
            desc_list.push_linked(loop_desc)?;
        }

        let tail_desc = TransferDescriptor::new(
            Addr::Relative(0),
            Addr::Relative(0),
            TransferCount::MAX,
            unit,
        )
        .with_src_inc(src_addr_inc)
        .with_dst_inc(dst_addr_inc)
        .with_ignore_single_requests(ignore_sreq);
        desc_list.push_linked(tail_desc)?;
    }

    Ok(TransferDescriptor::new(
        Addr::Absolute(src_addr),
        Addr::Absolute(dst_addr),
        // As a happy coincidence, calling `TransferCount::try_into` with a `unit_count` of 0 will result in an
        // error, so we can use that to set the unit count to `TransferCount::MAX` instead of doing
        // ```
        //  if (unit_count % Descriptor::MAX_TRANSFER_UNITS) == 0 {
        //      Descriptor::MAX_TRANSFER_UNITS
        //  } else {
        //      unit_count % Descriptor::MAX_TRANSFER_UNITS
        //  }
        // ```
        (unit_count % Descriptor::MAX_TRANSFER_UNITS)
            .try_into()
            .unwrap_or(TransferCount::MAX),
        unit,
    )
    .with_src_inc(src_addr_inc)
    .with_dst_inc(dst_addr_inc)
    .with_ignore_single_requests(ignore_sreq))
}

/// Construct an "extended" descriptor list and return a Transfer LINK Descriptor suitable to be written to the DMA
/// Channel in order to trigger the transfer with [`crate::dma::Channel::link_load()`].
///
/// This is "extended" because it can use an `ImmediateDescriptor` to write the loop count value to the DMA Channel if
/// necessary.
///
/// **DMA Channel registers**:
///     - LINK `TransferDescriptor`
///
/// **Descriptor list**:
///     - `ImmediateDescriptor` (write to `LDMA_CHx_LOOP`) -> `TransferDescriptor` -> `LoopTransferDescriptor`
///       -> `TransferDescriptor`
///
/// # `ignore_sreq` (Errata USART_E203 workaround)
///
/// When `ignore_sreq` is `true`, the IGNORESREQ bit is set on all transfer and loop
/// transfer descriptors built by this function (but not on `ImmediateDescriptor`s,
/// which are not transfer descriptors). This makes the LDMA ignore single requests
/// (SREQ) and only service the channel on multiple requests (REQ) — i.e., the LDMA
/// fills the peripheral FIFO only when it is empty rather than on every byte of
/// free space.
///
/// This is part of the workaround for errata USART_E203: in synchronous mode, if
/// the TX DMA is serviced too frequently it can starve the RX DMA, causing the
/// USART RX FIFO to overflow and received data to be dropped. Callers should set
/// `ignore_sreq = true` for TX descriptors and `false` for RX descriptors.
pub(crate) fn extended(
    channel: &Channel<'_>,
    src: TargetAddr,
    dst: TargetAddr,
    unit: UnitSize,
    unit_count: usize,
    ignore_sreq: bool,
    desc_list: &mut DescList,
) -> Result<(), Error> {
    let transfer_count = unit_count.div_ceil(Descriptor::MAX_TRANSFER_UNITS);

    if transfer_count > MAX_TRANSFER_COUNT {
        return Err(Error::InvalidTransferSize);
    }

    let (src_addr, src_addr_inc) = match src {
        TargetAddr::Fixed(addr) => (addr, AddrInc::None),
        TargetAddr::IncrementOne(addr) => (addr, AddrInc::One),
    };

    let (dst_addr, dst_addr_inc) = match dst {
        TargetAddr::Fixed(addr) => (addr, AddrInc::None),
        TargetAddr::IncrementOne(addr) => (addr, AddrInc::One),
    };

    let loop_count = transfer_count.saturating_sub(NON_LOOP_TRANSFER_COUNT);

    // Immediate Transfer needs to be written _before_ the first Transfer because it will change the SRC and DST
    // registers of the DMA Channel.
    // This way the first Transfer will set the absolute address of the buffer, and the subsequent Transfers can use
    // relative addressing. This is particularly important if the second Transfer is a Loop descriptor which can't use
    // an absolute address
    if loop_count > 0 {
        desc_list.push_linked(ImmediateDescriptor::new(
            (loop_count - 1) as u32,
            channel.regs().loop_().as_ptr().addr(),
        ))?;
    }

    desc_list.push_linked(
        TransferDescriptor::new(
            Addr::Absolute(src_addr),
            Addr::Absolute(dst_addr),
            // As a happy coincidence, calling `TransferCount::try_into` with a `unit_count` of `0` will result in an
            // error (DMA transfer count may not be 0), so we can use that to set the unit count to `TransferCount::MAX`
            // instead of doing
            // ```
            //  if (unit_count % Descriptor::MAX_TRANSFER_UNITS) == 0 {
            //      Descriptor::MAX_TRANSFER_UNITS
            //  } else {
            //      unit_count % Descriptor::MAX_TRANSFER_UNITS
            //  }
            // ```
            (unit_count % Descriptor::MAX_TRANSFER_UNITS)
                .try_into()
                .unwrap_or(TransferCount::MAX),
            unit,
        )
        .with_src_inc(src_addr_inc)
        .with_dst_inc(dst_addr_inc)
        .with_ignore_single_requests(ignore_sreq),
    )?;

    if transfer_count > 1 {
        if loop_count > 0 {
            let mut loop_desc = LoopTransferDescriptor::new(
                Addr::Relative(0),
                Addr::Relative(0),
                TransferCount::MAX,
                Addr::Relative(0),
                unit,
            )
            .with_src_inc(src_addr_inc)
            .with_dst_inc(dst_addr_inc);
            if ignore_sreq {
                loop_desc = loop_desc.with_ignore_single_requests();
            }
            desc_list.push_linked(loop_desc)?;
        }

        desc_list.push_linked(
            TransferDescriptor::new(
                Addr::Relative(0),
                Addr::Relative(0),
                TransferCount::MAX,
                unit,
            )
            .with_src_inc(src_addr_inc)
            .with_dst_inc(dst_addr_inc)
            .with_ignore_single_requests(ignore_sreq),
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer() -> TransferDescriptor {
        TransferDescriptor::new(
            Addr::Relative(0),
            Addr::Relative(0),
            TransferCount::MAX,
            UnitSize::Byte,
        )
    }

    /// Each descriptor links to the next one, and the last one to nothing
    #[test]
    fn linked_list() {
        let mut storage = [Descriptor::default(); 3];
        let address = storage.as_ptr().addr();

        let mut list = DescList::new(&mut storage);
        assert!(list.is_empty());
        list.push_linked(ImmediateDescriptor::new(1, 0x400E_2060))
            .unwrap();
        list.push_linked(SyncDescriptor::new()).unwrap();
        list.push_linked(transfer()).unwrap();
        assert_eq!(list.len(), 3);

        // What a channel loads the list with: an absolute link to the first descriptor
        let link = list.try_into_link_descriptor(FinMode::None).unwrap();
        assert_eq!(
            link.into_inner().raw,
            [0, 0, 0, (address as u32 & !0b11) | 0b10]
        );

        const TO_NEXT: u32 = 16 | 0b11;
        assert_eq!(
            storage.map(|descriptor| descriptor.raw[3]),
            [TO_NEXT, TO_NEXT, 0]
        );
        assert_eq!(storage[2].raw, transfer().into_inner().raw);
    }

    #[test]
    fn without_links() {
        let mut storage = [Descriptor::default(); 2];
        let mut list = DescList::new(&mut storage);
        list.push(transfer()).unwrap();
        list.push(transfer()).unwrap();
        assert_eq!(list.push(transfer()), Err(Error::DescriptorListOverflow));
        assert_eq!(storage.map(|descriptor| descriptor.raw[3]), [0, 0]);
    }

    #[test]
    fn empty_list() {
        let list = DescList::new(&mut []);
        assert_eq!(
            list.try_into_link_descriptor(FinMode::None).map(|_| ()),
            Err(Error::InvalidDescriptorList)
        );
    }
}
