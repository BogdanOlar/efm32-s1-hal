//! GPIO External Interrupts
//!
//! Bind an External Interrupt to a particular Pin.
//!
//! While any Exti can be assigned to any port, only some of the pins of that port can be bound to an Exti.
//!
//! |  ExtiId  |  Port  |      Pins      |
//! |----------|--------|----------------|
//! |     0    |   any  |  0,  1,  2,  3 |
//! |     1    |   any  |  0,  1,  2,  3 |
//! |     2    |   any  |  0,  1,  2,  3 |
//! |     3    |   any  |  0,  1,  2,  3 |
//! |     4    |   any  |  4,  5,  6,  7 |
//! |     5    |   any  |  4,  5,  6,  7 |
//! |     6    |   any  |  4,  5,  6,  7 |
//! |     7    |   any  |  4,  5,  6,  7 |
//! |     8    |   any  |  8,  9, 10, 11 |
//! |     9    |   any  |  8,  9, 10, 11 |
//! |    10    |   any  |  8,  9, 10, 11 |
//! |    11    |   any  |  8,  9, 10, 11 |
//! |    12    |   any  | 12, 13, 14, 15 |
//! |    13    |   any  | 12, 13, 14, 15 |
//! |    14    |   any  | 12, 13, 14, 15 |
//! |    15    |   any  | 12, 13, 14, 15 |
//!
//! An [`ExtiInput`] binds a pin to one of the external interrupt singletons (`p.Exti0`..`p.Exti15`). The table above
//! is checked at compile time: the pin and the external interrupt must belong to the same [`Group`].
//!
//! The even external interrupts trigger the `GPIO_EVEN` interrupt, and the odd ones the `GPIO_ODD` interrupt. The
//! interrupt of the external interrupt must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], and
//! [`ExtiInput::new`] enables it in the NVIC.
//!
//! With one of the embassy features, an `ExtiInput` can be awaited (`btn.wait_for_falling_edge().await`). The async
//! methods select the edge, and enable and disable the external interrupt themselves:
//!
//! ```rust,ignore
//! bind_interrupts!(struct Irqs {
//!     GPIO_EVEN => exti::InterruptHandler;
//!     GPIO_ODD => exti::InterruptHandler;
//! });
//!
//! let mut btn = ExtiInput::new(p.PF6, p.Exti6, Pull::None, Irqs);
//! btn.wait_for_falling_edge().await;
//! ```
//!
//! [`InterruptHandler`] clears the flags of all the raised (and enabled) external interrupts. To handle external
//! interrupts with your own interrupt handler, list it **before** `InterruptHandler`, and read the flags with
//! [`mmio::exti_flags_even`] / [`mmio::exti_flags_odd`]:
//!
//! ```rust,ignore
//! struct OnPress;
//!
//! impl interrupt::typelevel::Handler<interrupt::typelevel::GPIO_EVEN> for OnPress {
//!     unsafe fn on_interrupt() {
//!         for exti in exti::mmio::exti_flags_even() {
//!             // ...
//!         }
//!     }
//! }
//!
//! bind_interrupts!(struct Irqs {
//!     GPIO_EVEN => OnPress, exti::InterruptHandler;
//! });
//!
//! let mut btn = ExtiInput::new(p.PF6, p.Exti6, Pull::None, Irqs);
//! btn.set_edge(ExtiEdge::Falling);
//! btn.enable();
//! ```

use crate::{
    gpio::{GpioError, Input, Level, Pin, Pull},
    interrupt::{self, typelevel::Interrupt as _},
    peripherals,
};
use core::marker::PhantomData;
use embassy_hal_internal::{Peri, PeripheralType};

/// Number of External Interrupts
pub const EXTI_COUNT: usize = 16;

/// Handle the raised external interrupts of one of the GPIO interrupts
fn on_interrupt(flags: impl Iterator<Item = ExtiId>) {
    for exti in flags {
        // Clear the flag _before_ anything else, so that a new edge raises it again
        mmio::exti_clear(exti);

        #[cfg(feature = "_efemb")]
        asynch::on_interrupt(exti);
    }
}

/// GPIO interrupt handler, to be bound to both the `GPIO_EVEN` and `GPIO_ODD` interrupts with
/// [`crate::bind_interrupts!`]
///
/// It clears the flags of the raised (and enabled) external interrupts, and wakes the tasks awaiting them.
pub struct InterruptHandler {
    _private: (),
}

impl interrupt::typelevel::Handler<interrupt::typelevel::GPIO_EVEN> for InterruptHandler {
    unsafe fn on_interrupt() {
        on_interrupt(mmio::exti_flags_even());
    }
}

impl interrupt::typelevel::Handler<interrupt::typelevel::GPIO_ODD> for InterruptHandler {
    unsafe fn on_interrupt() {
        on_interrupt(mmio::exti_flags_odd());
    }
}

mod sealed {
    pub trait SealedGroup {}

    pub trait SealedChannel {
        const ID: super::ExtiId;
    }
}

/// Group of pins and external interrupts which can be bound to each other (see the table in the [module](self) docs)
pub trait Group: sealed::SealedGroup {}

/// Pins 0..3 and external interrupts 0..3
pub enum Group0 {}
/// Pins 4..7 and external interrupts 4..7
pub enum Group1 {}
/// Pins 8..11 and external interrupts 8..11
pub enum Group2 {}
/// Pins 12..15 and external interrupts 12..15
pub enum Group3 {}

impl sealed::SealedGroup for Group0 {}
impl sealed::SealedGroup for Group1 {}
impl sealed::SealedGroup for Group2 {}
impl sealed::SealedGroup for Group3 {}
impl Group for Group0 {}
impl Group for Group1 {}
impl Group for Group2 {}
impl Group for Group3 {}

/// Pin which can be bound to the external interrupts of its [`Group`]
///
/// This trait is lost when converting a pin to an [`AnyPin`](crate::gpio::AnyPin).
pub trait ExtiPin: Pin {
    /// Group of the pin
    type Group: Group;
}

/// External interrupt singleton (`peripherals::Exti0`..`peripherals::Exti15`)
#[allow(private_bounds)]
pub trait Channel: PeripheralType + sealed::SealedChannel {
    /// Group of the external interrupt
    type Group: Group;
    /// GPIO interrupt triggered by the external interrupt (`GPIO_EVEN` or `GPIO_ODD`)
    type Interrupt: interrupt::typelevel::Interrupt;

    /// External interrupt ID
    fn id(&self) -> ExtiId {
        Self::ID
    }
}

macro_rules! impl_channels {
    ($(($name:ident, $group:ident, $irq:ident)),* $(,)?) => {
        $(
            impl sealed::SealedChannel for peripherals::$name {
                const ID: ExtiId = ExtiId::$name;
            }

            impl Channel for peripherals::$name {
                type Group = $group;
                type Interrupt = interrupt::typelevel::$irq;
            }
        )*
    };
}

impl_channels!(
    (Exti0, Group0, GPIO_EVEN),
    (Exti1, Group0, GPIO_ODD),
    (Exti2, Group0, GPIO_EVEN),
    (Exti3, Group0, GPIO_ODD),
    (Exti4, Group1, GPIO_EVEN),
    (Exti5, Group1, GPIO_ODD),
    (Exti6, Group1, GPIO_EVEN),
    (Exti7, Group1, GPIO_ODD),
    (Exti8, Group2, GPIO_EVEN),
    (Exti9, Group2, GPIO_ODD),
    (Exti10, Group2, GPIO_EVEN),
    (Exti11, Group2, GPIO_ODD),
    (Exti12, Group3, GPIO_EVEN),
    (Exti13, Group3, GPIO_ODD),
    (Exti14, Group3, GPIO_EVEN),
    (Exti15, Group3, GPIO_ODD),
);

/// Input pin bound to an external interrupt
///
/// The external interrupt starts disabled, with no edge selected. Dropping the `ExtiInput` disables the external
/// interrupt and disconnects the pin.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ExtiInput<'d> {
    pin: Input<'d>,
    exti: ExtiId,
    _channel: PhantomData<&'d mut ()>,
}

impl<'d> ExtiInput<'d> {
    /// Create an input pin bound to the external interrupt `channel`
    ///
    /// The pin and the external interrupt must belong to the same [`Group`]. The GPIO interrupt of the external
    /// interrupt (`GPIO_EVEN` or `GPIO_ODD`) must be bound to [`InterruptHandler`], and is enabled in the NVIC.
    pub fn new<P: ExtiPin, C: Channel<Group = P::Group>>(
        pin: Peri<'d, P>,
        channel: Peri<'d, C>,
        pull: Pull,
        _irq: impl interrupt::typelevel::Binding<C::Interrupt, InterruptHandler> + 'd,
    ) -> Self
    where
        InterruptHandler: interrupt::typelevel::Handler<C::Interrupt>,
    {
        Self::bind(Input::new(pin, pull), channel)
    }

    /// Same as [`ExtiInput::new`], with the input glitch suppression filter enabled
    pub fn new_with_filter<P: ExtiPin, C: Channel<Group = P::Group>>(
        pin: Peri<'d, P>,
        channel: Peri<'d, C>,
        pull: Pull,
        _irq: impl interrupt::typelevel::Binding<C::Interrupt, InterruptHandler> + 'd,
    ) -> Self
    where
        InterruptHandler: interrupt::typelevel::Handler<C::Interrupt>,
    {
        Self::bind(Input::new_with_filter(pin, pull), channel)
    }

    fn bind<C: Channel>(pin: Input<'d>, channel: Peri<'d, C>) -> Self {
        let exti = channel.id();
        critical_section::with(|_| {
            mmio::exti_disable(exti);
            mmio::exti_clear(exti);
            mmio::exti_edge_clear(exti, ExtiEdge::Both);
            // The type system checked that the pin and the external interrupt are in the same group
            mmio::exti_bind_unchecked(exti, pin.pin.pin.port(), pin.pin.pin.pin());
        });
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the caller's `Binding`). It's shared by the
        // other even (or odd) external interrupts, so it's never disabled
        unsafe { C::Interrupt::enable() };
        Self {
            pin,
            exti,
            _channel: PhantomData,
        }
    }

    /// External interrupt ID
    pub fn id(&self) -> ExtiId {
        self.exti
    }

    /// Get whether the pin input level is high
    pub fn is_high(&self) -> bool {
        self.pin.is_high()
    }

    /// Get whether the pin input level is low
    pub fn is_low(&self) -> bool {
        self.pin.is_low()
    }

    /// Get the pin input level
    pub fn get_level(&self) -> Level {
        self.pin.get_level()
    }

    /// Select the edge(s) which trigger the external interrupt
    ///
    /// This also clears the external interrupt flag, since selecting an edge may raise it without an actual edge.
    pub fn set_edge(&mut self, edge: ExtiEdge) {
        critical_section::with(|_| {
            // Keep the false flag from triggering the interrupt
            let enabled = mmio::exti_is_enabled(self.exti);
            mmio::exti_disable(self.exti);
            mmio::exti_edge_select(self.exti, edge);
            mmio::exti_clear(self.exti);
            if enabled {
                mmio::exti_enable(self.exti);
            }
        });
    }

    /// Get the edge(s) which trigger the external interrupt
    pub fn edge(&self) -> Option<ExtiEdge> {
        mmio::exti_edge_get(self.exti)
    }

    /// Enable the external interrupt
    pub fn enable(&mut self) {
        mmio::exti_enable(self.exti);
    }

    /// Disable the external interrupt
    pub fn disable(&mut self) {
        mmio::exti_disable(self.exti);
    }

    /// Get whether the external interrupt flag is raised
    pub fn is_pending(&self) -> bool {
        mmio::exti_get(self.exti)
    }

    /// Clear the external interrupt flag
    pub fn clear(&mut self) {
        mmio::exti_clear(self.exti);
    }
}

impl<'d> Drop for ExtiInput<'d> {
    fn drop(&mut self) {
        critical_section::with(|_| {
            mmio::exti_disable(self.exti);
            mmio::exti_clear(self.exti);
            mmio::exti_edge_clear(self.exti, ExtiEdge::Both);
        });
    }
}

impl<'d> embedded_hal::digital::ErrorType for ExtiInput<'d> {
    type Error = core::convert::Infallible;
}

impl<'d> embedded_hal::digital::InputPin for ExtiInput<'d> {
    fn is_high(&mut self) -> Result<bool, Self::Error> {
        Ok((*self).is_high())
    }

    fn is_low(&mut self) -> Result<bool, Self::Error> {
        Ok((*self).is_low())
    }
}

#[cfg(feature = "_efemb")]
impl<'d> ExtiInput<'d> {
    /// Wait until the pin is high. If it is already high, return immediately.
    pub async fn wait_for_high(&mut self) {
        let wait = asynch::ExtiFuture::new(self.exti, ExtiEdge::Rising);
        if self.is_high() {
            return;
        }
        wait.await
    }

    /// Wait until the pin is low. If it is already low, return immediately.
    pub async fn wait_for_low(&mut self) {
        let wait = asynch::ExtiFuture::new(self.exti, ExtiEdge::Falling);
        if self.is_low() {
            return;
        }
        wait.await
    }

    /// Wait for the pin to undergo a transition from low to high.
    pub async fn wait_for_rising_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, ExtiEdge::Rising).await
    }

    /// Wait for the pin to undergo a transition from high to low.
    pub async fn wait_for_falling_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, ExtiEdge::Falling).await
    }

    /// Wait for the pin to undergo any transition, i.e low to high OR high to low.
    pub async fn wait_for_any_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, ExtiEdge::Both).await
    }
}

#[cfg(feature = "_efemb")]
impl<'d> embedded_hal_async::digital::Wait for ExtiInput<'d> {
    async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
        self.wait_for_high().await;
        Ok(())
    }

    async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
        self.wait_for_low().await;
        Ok(())
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
        self.wait_for_rising_edge().await;
        Ok(())
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
        self.wait_for_falling_edge().await;
        Ok(())
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
        self.wait_for_any_edge().await;
        Ok(())
    }
}

/// Async support: an [`asynch::ExtiFuture`] marks its external interrupt as awaited, and the interrupt handler
/// disables it and wakes the task.
#[cfg(feature = "_efemb")]
mod asynch {
    use super::{EXTI_COUNT, ExtiEdge, ExtiId, mmio};
    use core::{
        future::Future,
        pin::Pin,
        sync::atomic::{AtomicU16, Ordering},
        task::{Context, Poll},
    };
    use embassy_sync::waitqueue::AtomicWaker;

    /// Embassy task wakers for each external interrupt
    static WAKERS: [AtomicWaker; EXTI_COUNT] = [const { AtomicWaker::new() }; EXTI_COUNT];
    /// External interrupts awaited by an `ExtiFuture`, one bit each
    static AWAITED: AtomicU16 = AtomicU16::new(0);

    /// Called by the GPIO interrupt handler for each raised external interrupt
    pub(super) fn on_interrupt(exti: ExtiId) {
        let bit = 1 << exti as u16;
        if AWAITED.fetch_and(!bit, Ordering::AcqRel) & bit != 0 {
            mmio::exti_disable(exti);
            WAKERS[exti as usize].wake();
        }
    }

    #[must_use = "futures do nothing unless you `.await` or poll them"]
    pub(super) struct ExtiFuture {
        exti: ExtiId,
    }

    impl ExtiFuture {
        /// Arm the external interrupt for the given edge
        pub(super) fn new(exti: ExtiId, edge: ExtiEdge) -> Self {
            critical_section::with(|_| {
                mmio::exti_disable(exti);
                // Selecting an edge raises the flag if the pin is already at the level which follows that edge, so the
                // flag must be cleared _after_ this
                mmio::exti_edge_select(exti, edge);
                mmio::exti_clear(exti);
                AWAITED.fetch_or(1 << exti as u16, Ordering::AcqRel);
                mmio::exti_enable(exti);
            });
            Self { exti }
        }
    }

    impl Future for ExtiFuture {
        type Output = ();

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            WAKERS[self.exti as usize].register(cx.waker());

            // The interrupt handler clears the awaited bit when the edge occurred
            if AWAITED.load(Ordering::Acquire) & (1 << self.exti as u16) == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }
    }

    impl Drop for ExtiFuture {
        fn drop(&mut self) {
            // Disarm the external interrupt if the edge did not occur
            critical_section::with(|_| {
                let bit = 1 << self.exti as u16;
                if AWAITED.fetch_and(!bit, Ordering::AcqRel) & bit != 0 {
                    mmio::exti_disable(self.exti);
                }
            });
        }
    }
}

/// External Interrupt ID
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ExtiId {
    /// External Interrupt 0
    Exti0,
    /// External Interrupt 1
    Exti1,
    /// External Interrupt 2
    Exti2,
    /// External Interrupt 3
    Exti3,
    /// External Interrupt 4
    Exti4,
    /// External Interrupt 5
    Exti5,
    /// External Interrupt 6
    Exti6,
    /// External Interrupt 7
    Exti7,
    /// External Interrupt 8
    Exti8,
    /// External Interrupt 9
    Exti9,
    /// External Interrupt 10
    Exti10,
    /// External Interrupt 11
    Exti11,
    /// External Interrupt 12
    Exti12,
    /// External Interrupt 13
    Exti13,
    /// External Interrupt 14
    Exti14,
    /// External Interrupt 15
    Exti15,
}

impl ExtiId {
    pub(crate) const fn from_u8_unchecked(e: u8) -> Self {
        match e & 0b1111 {
            0 => Self::Exti0,
            1 => Self::Exti1,
            2 => Self::Exti2,
            3 => Self::Exti3,
            4 => Self::Exti4,
            5 => Self::Exti5,
            6 => Self::Exti6,
            7 => Self::Exti7,
            8 => Self::Exti8,
            9 => Self::Exti9,
            10 => Self::Exti10,
            11 => Self::Exti11,
            12 => Self::Exti12,
            13 => Self::Exti13,
            14 => Self::Exti14,
            15 => Self::Exti15,
            _ => ::core::unreachable!(),
        }
    }
}

impl TryFrom<u8> for ExtiId {
    type Error = GpioError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Exti0),
            1 => Ok(Self::Exti1),
            2 => Ok(Self::Exti2),
            3 => Ok(Self::Exti3),
            4 => Ok(Self::Exti4),
            5 => Ok(Self::Exti5),
            6 => Ok(Self::Exti6),
            7 => Ok(Self::Exti7),
            8 => Ok(Self::Exti8),
            9 => Ok(Self::Exti9),
            10 => Ok(Self::Exti10),
            11 => Ok(Self::Exti11),
            12 => Ok(Self::Exti12),
            13 => Ok(Self::Exti13),
            14 => Ok(Self::Exti14),
            15 => Ok(Self::Exti15),
            _ => Err(GpioError::InvalidExiValue(value)),
        }
    }
}

/// External Interrupt Edge
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ExtiEdge {
    /// Rising edge
    Rising,
    /// Falling edge
    Falling,
    /// Both Rising and Falling edges
    Both,
}

/// Access functions for external interrupts Memory Mapped IO
pub mod mmio {
    use crate::gpio::{
        exti::{ExtiEdge, ExtiId},
        port::PortId,
    };

    const SEL_GROUP_SIZE: u8 = 4;
    /// Selection groups per register (either High or Low versions of `EXTIPSEL` and `EXTIPINSEL` registers)
    const SEL_GROUPS: u8 = u32::BITS as u8 / SEL_GROUP_SIZE;
    const SEL_PORT_BIT_MASK: u32 = 0x0F;
    const SEL_PIN_BIT_MASK: u32 = 0b11;

    pub(crate) fn exti_bind_unchecked(exti: ExtiId, port: PortId, pin: u8) {
        let gpio = gpio();
        let offset = (exti as u8 % SEL_GROUPS) * SEL_GROUP_SIZE;
        let port_reg_val = (port as u32) << offset;
        let port_mask = SEL_PORT_BIT_MASK << offset;
        let pin_reg_val = ((pin as u32) % SEL_GROUP_SIZE as u32) << offset;
        let pin_mask = SEL_PIN_BIT_MASK << offset;

        if exti_is_low_reg(exti) {
            gpio.extipsell()
                .modify(|w| w.0 = (w.0 & !port_mask) | port_reg_val);
            gpio.extipinsell()
                .modify(|w| w.0 = (w.0 & !pin_mask) | pin_reg_val);
        } else {
            gpio.extipselh()
                .modify(|w| w.0 = (w.0 & !port_mask) | port_reg_val);
            gpio.extipinselh()
                .modify(|w| w.0 = (w.0 & !pin_mask) | pin_reg_val);
        }
    }

    /// Get the pin binding (port, pin number) of the given external interrupt ID
    pub fn exti_bind_get(exti: ExtiId) -> (PortId, u8) {
        let gpio = gpio();

        let pin_base_id = (exti as u8 / SEL_GROUP_SIZE) * SEL_GROUP_SIZE;
        let offset = (exti as u8 % SEL_GROUPS) * SEL_GROUP_SIZE;
        let port_mask = SEL_PORT_BIT_MASK << offset;
        let pin_mask = SEL_PIN_BIT_MASK << offset;

        let (port_reg_val, pin_reg_val) = match exti_is_low_reg(exti) {
            true => (gpio.extipsell().read().0, gpio.extipinsell().read().0),
            false => (gpio.extipselh().read().0, gpio.extipinselh().read().0),
        };
        let port = ((port_reg_val & port_mask) >> offset) as u8;
        let pin = ((pin_reg_val & pin_mask) >> offset) as u8 + pin_base_id;

        (PortId::from_u8_unchecked(port), pin)
    }

    /// Enable given external interrupt
    pub fn exti_enable(exti: ExtiId) {
        gpio()
            .ien()
            .modify(|w| w.set_ext(w.ext() | (1u16 << exti as u8)));
    }

    /// Check if external interrupt is enabled
    pub fn exti_is_enabled(exti: ExtiId) -> bool {
        gpio().ien().read().ext() & (1u16 << exti as u8) != 0
    }

    /// Disable given external interrupt
    pub fn exti_disable(exti: ExtiId) {
        gpio()
            .ien()
            .modify(|w| w.set_ext(w.ext() & !(1u16 << exti as u8)));
    }

    /// Checl if the interrupt flag is raised for the given external interrupt
    pub fn exti_get(exti: ExtiId) -> bool {
        (gpio().if_().read().ext() & (1u16 << exti as u8)) != 0
    }

    /// Iterator over the raised flags of the enabled EVEN external interrupts
    ///
    /// The flags of disabled external interrupts are left out, so that they can be polled with [`exti_get`].
    pub fn exti_flags_even() -> impl Iterator<Item = ExtiId> {
        let gpio = gpio();
        let exti_cached_flags = gpio.if_().read().ext() & gpio.ien().read().ext();

        (ExtiId::Exti0 as u8..=ExtiId::Exti14 as u8)
            .step_by(2)
            .filter(move |i| ((1u16 << *i) & exti_cached_flags) != 0)
            .map(ExtiId::from_u8_unchecked)
    }

    /// Iterator over the raised flags of the enabled ODD external interrupts
    ///
    /// The flags of disabled external interrupts are left out, so that they can be polled with [`exti_get`].
    pub fn exti_flags_odd() -> impl Iterator<Item = ExtiId> {
        let gpio = gpio();
        let exti_cached_flags = gpio.if_().read().ext() & gpio.ien().read().ext();

        (ExtiId::Exti1 as u8..=ExtiId::Exti15 as u8)
            .step_by(2)
            .filter(move |i| ((1u16 << *i) & exti_cached_flags) != 0)
            .map(ExtiId::from_u8_unchecked)
    }

    /// Clear external interrupt flag
    pub fn exti_clear(exti: ExtiId) {
        gpio().ifc().write(|w| w.set_ext(1u16 << exti as u8));
    }

    /// Select the edge which triggers the external interrupt
    ///
    /// This raises the external interrupt flag if the pin is already at the level which follows that edge.
    pub fn exti_edge_select(exti: ExtiId, edge: ExtiEdge) {
        let gpio = gpio();
        let exti_mask = 1u16 << exti as u8;

        match edge {
            ExtiEdge::Rising => {
                gpio.extirise()
                    .modify(|w| w.set_extirise(w.extirise() | exti_mask));
                gpio.extifall()
                    .modify(|w| w.set_extifall(w.extifall() & !exti_mask));
            }
            ExtiEdge::Falling => {
                gpio.extirise()
                    .modify(|w| w.set_extirise(w.extirise() & !exti_mask));
                gpio.extifall()
                    .modify(|w| w.set_extifall(w.extifall() | exti_mask));
            }
            ExtiEdge::Both => {
                gpio.extirise()
                    .modify(|w| w.set_extirise(w.extirise() | exti_mask));
                gpio.extifall()
                    .modify(|w| w.set_extifall(w.extifall() | exti_mask));
            }
        };
    }

    /// Get the edge(s) which trigger the external interrupt
    pub fn exti_edge_get(exti: ExtiId) -> Option<ExtiEdge> {
        let gpio = gpio();
        let exti_mask = 1u16 << exti as u8;

        let rising = (gpio.extirise().read().extirise() & exti_mask) != 0;
        let falling = (gpio.extifall().read().extifall() & exti_mask) != 0;

        if rising && falling {
            Some(ExtiEdge::Both)
        } else if rising {
            Some(ExtiEdge::Rising)
        } else if falling {
            Some(ExtiEdge::Falling)
        } else {
            None
        }
    }

    /// Clear the edge(s) which trigger the external interrupt
    pub fn exti_edge_clear(exti: ExtiId, edge: ExtiEdge) {
        let gpio = gpio();
        let exti_mask = !(1u16 << exti as u8);

        if edge == ExtiEdge::Rising || edge == ExtiEdge::Both {
            gpio.extirise()
                .modify(|w| w.set_extirise(w.extirise() & exti_mask));
        }

        if edge == ExtiEdge::Falling || edge == ExtiEdge::Both {
            gpio.extifall()
                .modify(|w| w.set_extifall(w.extifall() & exti_mask));
        }
    }

    /// Enable energy mode 4 wake up for the given external interrupt
    pub fn exti_enable_em4wu(exti: ExtiId) {
        gpio().ien().modify(|w| w.set_em4wu(1u16 << exti as u8));
    }

    /// Check if the pin with the given number can be bound to given Exti
    pub const fn exti_is_bind_valid(exti: ExtiId, pin: u8) -> bool {
        let exti_group = exti as u8 / SEL_GROUP_SIZE;
        let pin_group = pin / SEL_GROUP_SIZE;
        exti_group == pin_group
    }

    const fn exti_is_low_reg(exti: ExtiId) -> bool {
        (exti as u8) < (ExtiId::Exti8 as u8)
    }

    #[inline(always)]
    fn gpio() -> crate::pac::gpio::Gpio {
        crate::pac::GPIO
    }
}
