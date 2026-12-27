//! Register-level DMA functions

use crate::SingleCycleRMW;
use crate::dma::descriptor::Descriptor;
use crate::dma::{CHANNEL_COUNT, ChReqSel, ChannelId, Error};
use crate::pac::ldma::{Ldma, regs::Ifs};

/// The synchronization trigger with the same number as the channel, as a bit. It's 0 for the channels above 7, since
/// there are only 8 triggers, for all the channels together.
fn sync_trigger(id: ChannelId) -> u32 {
    (1 << id as u8) & 0xFF
}

/// Disable "Synchronization PRS Set Enable"
pub(crate) fn ctrl_syncprsseten_clear(id: ChannelId) {
    dma().ctrl().sc_clear(sync_trigger(id));
}

/// Disable "Synchronization PRS Clear Enable"
pub(crate) fn ctrl_syncprsclren_clear(id: ChannelId) {
    dma().ctrl().sc_clear(sync_trigger(id) << 8);
}

pub(crate) fn sync_clear(id: ChannelId) {
    dma().sync().sc_clear(sync_trigger(id));
}

/// Get channel enabled
pub(crate) fn chen(id: ChannelId) -> bool {
    dma().chen().read().chen() & (1 << id as u8) != 0
}

/// Enable channel
pub(crate) fn chen_set(id: ChannelId) {
    dma().chen().sc_set(1 << id as u8);
}

/// Disable channel
pub(crate) fn chen_clear(id: ChannelId) {
    dma().chen().sc_clear(1 << id as u8);
}

pub(crate) fn ch_done(id: ChannelId) -> bool {
    dma().chdone().read().chdone() & (1 << id as u8) != 0
}

pub(crate) fn ch_done_set(id: ChannelId) {
    dma().chdone().sc_set(1 << id as u8);
}

pub(crate) fn ch_done_clear(id: ChannelId) {
    dma().chdone().sc_clear(1 << id as u8);
}

pub(crate) fn dbghalt_clear(id: ChannelId) {
    dma().dbghalt().sc_clear(1 << id as u8);
}

pub(crate) fn dbghalt_set(id: ChannelId) {
    dma().dbghalt().sc_set(1 << id as u8);
}

pub(crate) fn reqdis_clear(id: ChannelId) {
    dma().reqdis().sc_clear(1 << id as u8);
}

/// Clear the requests which the channel has registered
pub(crate) fn reqclear_set(id: ChannelId) {
    dma().reqclear().write(|w| w.set_reqclear(1 << id as u8));
}

pub(crate) fn ch_busy(id: ChannelId) -> bool {
    dma().chbusy().read().busy() & (1 << id as u8) != 0
}

pub(crate) fn ien(id: ChannelId) -> bool {
    (dma().ien().read().done() & (1 << id as u8)) != 0
}

/// Set IEN flag for channel (single-cycle read-modify-write)
pub(crate) fn ien_set(id: ChannelId) {
    dma().ien().sc_set(1 << id as u8);
}

/// Clear IEN flag for channel (single-cycle read-modify-write)
pub(crate) fn ien_clear(id: ChannelId) {
    dma().ien().sc_clear(1 << id as u8);
}

/// Clear interrupt flag for channel
pub(crate) fn ifc_set(id: ChannelId) {
    dma().ifc().write_value(Ifs(1 << id as u8));
}

pub(crate) fn ch_error() -> Option<ChannelId> {
    if dma().if_().read().error() {
        Some(ChannelId::from_u8_unchecked(
            dma().status().read().cherror(),
        ))
    } else {
        None
    }
}

pub(crate) fn if_error_clear() {
    dma().ifc().write(|w| w.set_error(true));
}

/// Enable the LDMA error interrupt (LDMA_IEN.ERROR, bit 31).
///
/// This must be set so the LDMA interrupt fires when a channel transfer error
/// occurs, not only when a channel DONE flag is set. Without this, a channel
/// that stops due to a bus error will never generate an interrupt, causing the
/// transfer to hang indefinitely.
pub(crate) fn ien_error_enable() {
    dma().ien().sc_set(1u32 << 31);
}

pub(crate) fn swreq(id: ChannelId) {
    dma().swreq().write(|w| w.set_swreq(1 << id as u8));
}

pub(crate) fn ch_loop(id: ChannelId) -> u8 {
    ch(id).loop_().read().loopcnt()
}

pub(crate) fn ch_loop_set(id: ChannelId, loop_count: u8) {
    ch(id).loop_().write(|w| w.set_loopcnt(loop_count));
}

/// Set Channel Peripheral Request Select
pub(crate) fn reqsel(id: ChannelId) -> Result<ChReqSel, Error> {
    let sig = ch(id).reqsel().read().sigsel();
    let source = ch(id).reqsel().read().sourcesel();
    let raw = ((sig as u16) << 6) | source.to_bits() as u16;

    raw.try_into()
}

/// Set Channel Peripheral Request Select
pub(crate) fn set_reqsel(id: ChannelId, source: ChReqSel) {
    let sig = ((source as u16) & 0b1111) as u8;
    let source = (((source as u16) >> 4) & 0b111111) as u8;

    ch(id).reqsel().write(|w| {
        w.set_sigsel(sig);
        w.set_sourcesel(crate::pac::ldma::vals::ChReqselSourcesel::from_bits(
            source,
        ));
    });
}

pub(crate) fn ch_link_load(id: ChannelId) {
    dma().linkload().write(|w| w.set_linkload(1 << id as u8));
}

pub(crate) fn ch_write_descriptor(id: ChannelId, descr: &Descriptor) {
    ch(id).ctrl().write_value(crate::pac::ldma::regs::ChCtrl(
        descr.raw[Descriptor::INDEX_CTRL],
    ));
    ch(id).src().write_value(descr.raw[Descriptor::INDEX_SRC]);
    ch(id).dst().write_value(descr.raw[Descriptor::INDEX_DST]);
    ch(id).link().write_value(crate::pac::ldma::regs::ChLink(
        descr.raw[Descriptor::INDEX_LINK],
    ));
}

/// Iterator over all raised channel DMA done flags
pub(crate) fn if_raised() -> impl Iterator<Item = ChannelId> {
    let cached_flags = dma().if_().read().done();

    (0..CHANNEL_COUNT as u8)
        .filter(move |i| ((1 << *i) & cached_flags) != 0)
        .map(ChannelId::from_u8_unchecked)
}

/// Get the DMA (pac) peripheral
pub(crate) fn dma() -> Ldma {
    crate::pac::LDMA
}

/// Get the register block for a given DMA channel.
pub(crate) fn ch(id: ChannelId) -> crate::pac::ldma::Channel {
    dma().ch(id as usize)
}
