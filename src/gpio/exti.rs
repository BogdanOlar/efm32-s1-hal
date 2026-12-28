//! GPIO External Interrupts
//!
//! Bind an External Interrupt to a particular Pin.
//!
//! While any Exti can be assigned to any port, only some of the pins of that port can be bound to an Exti.
//!
//! |    Id    |  Port  |      Pins      |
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
//! [`raised_even`] / [`raised_odd`]:
//!
//! ```rust,ignore
//! struct OnPress;
//!
//! impl interrupt::typelevel::Handler<interrupt::typelevel::GPIO_EVEN> for OnPress {
//!     unsafe fn on_interrupt() {
//!         for exti in exti::raised_even() {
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
//! btn.set_edge(Edge::Falling);
//! btn.enable();
//! ```

use crate::{
    SingleCycleRMW,
    gpio::{Error, Input, Level, Pin, PortId, Pull},
    interrupt::{self, typelevel::Interrupt as _},
    pac::GPIO,
    peripherals,
};
use core::marker::PhantomData;
use embassy_hal_internal::{Peri, PeripheralType};

/// Number of External Interrupts
pub const EXTI_COUNT: usize = 16;

/// Raised flags of the enabled external interrupts with an even number, for a handler of the `GPIO_EVEN` interrupt
///
/// The flags of the disabled external interrupts are left out, so that they can be polled with [`ExtiInput::is_pending`].
pub fn raised_even() -> impl Iterator<Item = Id> {
    raised(Id::Exti0)
}

/// Raised flags of the enabled external interrupts with an odd number, for a handler of the `GPIO_ODD` interrupt
///
/// The flags of the disabled external interrupts are left out, so that they can be polled with [`ExtiInput::is_pending`].
pub fn raised_odd() -> impl Iterator<Item = Id> {
    raised(Id::Exti1)
}

/// Raised flags of the enabled external interrupts, for every second one from `first` on
fn raised(first: Id) -> impl Iterator<Item = Id> {
    let flags = GPIO.if_().read().ext() & GPIO.ien().read().ext();
    (first as u8..EXTI_COUNT as u8)
        .step_by(2)
        .map(Id::from_u8_unchecked)
        .filter(move |exti| flags & exti.mask() != 0)
}

/// Handle the raised external interrupts of one of the GPIO interrupts
fn on_interrupt(flags: impl Iterator<Item = Id>) {
    for exti in flags {
        // Clear the flag _before_ anything else, so that a new edge raises it again
        exti.clear();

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
        on_interrupt(raised_even());
    }
}

impl interrupt::typelevel::Handler<interrupt::typelevel::GPIO_ODD> for InterruptHandler {
    unsafe fn on_interrupt() {
        on_interrupt(raised_odd());
    }
}

mod sealed {
    pub trait SealedGroup {}

    pub trait SealedChannel {
        const ID: super::Id;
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
pub trait GroupPin: Pin {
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
    fn id(&self) -> Id {
        Self::ID
    }
}

macro_rules! impl_channels {
    ($(($name:ident, $group:ident, $irq:ident)),* $(,)?) => {
        $(
            impl sealed::SealedChannel for peripherals::$name {
                const ID: Id = Id::$name;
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
    exti: Id,
    _channel: PhantomData<&'d mut ()>,
}

impl<'d> ExtiInput<'d> {
    /// Create an input pin bound to the external interrupt `channel`
    ///
    /// The pin and the external interrupt must belong to the same [`Group`]. The GPIO interrupt of the external
    /// interrupt (`GPIO_EVEN` or `GPIO_ODD`) must be bound to [`InterruptHandler`], and is enabled in the NVIC.
    pub fn new<P: GroupPin, C: Channel<Group = P::Group>>(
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
    pub fn new_with_filter<P: GroupPin, C: Channel<Group = P::Group>>(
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
            exti.disable();
            exti.clear();
            exti.set_edge(None);
            // The type system checked that the pin and the external interrupt are in the same group
            exti.bind(pin.pin.pin.port(), pin.pin.pin.pin());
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
    pub fn id(&self) -> Id {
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
    pub fn set_edge(&mut self, edge: Edge) {
        critical_section::with(|_| {
            // Keep the false flag from triggering the interrupt
            let enabled = self.exti.is_enabled();
            self.exti.disable();
            self.exti.set_edge(Some(edge));
            self.exti.clear();
            if enabled {
                self.exti.enable();
            }
        });
    }

    /// Get the edge(s) which trigger the external interrupt
    pub fn edge(&self) -> Option<Edge> {
        self.exti.edge()
    }

    /// Enable the external interrupt
    pub fn enable(&mut self) {
        self.exti.enable();
    }

    /// Disable the external interrupt
    pub fn disable(&mut self) {
        self.exti.disable();
    }

    /// Get whether the external interrupt is enabled
    pub fn is_enabled(&self) -> bool {
        self.exti.is_enabled()
    }

    /// Get whether the external interrupt flag is raised
    pub fn is_pending(&self) -> bool {
        self.exti.is_raised()
    }

    /// Clear the external interrupt flag
    pub fn clear(&mut self) {
        self.exti.clear();
    }
}

impl<'d> Drop for ExtiInput<'d> {
    fn drop(&mut self) {
        critical_section::with(|_| {
            self.exti.disable();
            self.exti.clear();
            self.exti.set_edge(None);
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
        let wait = asynch::ExtiFuture::new(self.exti, Edge::Rising);
        if self.is_high() {
            return;
        }
        wait.await
    }

    /// Wait until the pin is low. If it is already low, return immediately.
    pub async fn wait_for_low(&mut self) {
        let wait = asynch::ExtiFuture::new(self.exti, Edge::Falling);
        if self.is_low() {
            return;
        }
        wait.await
    }

    /// Wait for the pin to undergo a transition from low to high.
    pub async fn wait_for_rising_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, Edge::Rising).await
    }

    /// Wait for the pin to undergo a transition from high to low.
    pub async fn wait_for_falling_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, Edge::Falling).await
    }

    /// Wait for the pin to undergo any transition, i.e low to high OR high to low.
    pub async fn wait_for_any_edge(&mut self) {
        asynch::ExtiFuture::new(self.exti, Edge::Both).await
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
    use super::{EXTI_COUNT, Edge, Id};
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
    pub(super) fn on_interrupt(exti: Id) {
        let bit = 1 << exti as u16;
        if AWAITED.fetch_and(!bit, Ordering::AcqRel) & bit != 0 {
            exti.disable();
            WAKERS[exti as usize].wake();
        }
    }

    #[must_use = "futures do nothing unless you `.await` or poll them"]
    pub(super) struct ExtiFuture {
        exti: Id,
    }

    impl ExtiFuture {
        /// Arm the external interrupt for the given edge
        pub(super) fn new(exti: Id, edge: Edge) -> Self {
            critical_section::with(|_| {
                exti.disable();
                // Selecting an edge raises the flag if the pin is already at the level which follows that edge, so the
                // flag must be cleared _after_ this
                exti.set_edge(Some(edge));
                exti.clear();
                AWAITED.fetch_or(1 << exti as u16, Ordering::AcqRel);
                exti.enable();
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
                    self.exti.disable();
                }
            });
        }
    }
}

/// External Interrupt ID
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Id {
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

impl Id {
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

    /// Bit of the external interrupt in its registers
    const fn mask(self) -> u16 {
        1 << self as u8
    }

    fn enable(self) {
        // Atomic, since the interrupt handler can disable others at any time
        GPIO.ien().sc_set(self.mask() as u32);
    }

    fn disable(self) {
        GPIO.ien().sc_clear(self.mask() as u32);
    }

    fn is_enabled(self) -> bool {
        GPIO.ien().read().ext() & self.mask() != 0
    }

    fn is_raised(self) -> bool {
        GPIO.if_().read().ext() & self.mask() != 0
    }

    fn clear(self) {
        GPIO.ifc().write(|w| w.set_ext(self.mask()));
    }

    /// Select the pin which triggers the external interrupt. It must be in the same [`Group`].
    fn bind(self, port: PortId, pin: u8) {
        // Each register has 8 fields, 4 bits apart
        let offset = (self as u8 % 8) * 4;
        let set = |reg: &mut u32, mask: u32, value: u32| {
            *reg = (*reg & !(mask << offset)) | (value << offset);
        };
        let port = port as u32;
        let pin_in_group = pin as u32 % 4;

        if (self as u8) < 8 {
            GPIO.extipsell().modify(|w| set(&mut w.0, 0b1111, port));
            GPIO.extipinsell()
                .modify(|w| set(&mut w.0, 0b11, pin_in_group));
        } else {
            GPIO.extipselh().modify(|w| set(&mut w.0, 0b1111, port));
            GPIO.extipinselh()
                .modify(|w| set(&mut w.0, 0b11, pin_in_group));
        }
    }

    /// Select the edge(s) which trigger the external interrupt
    ///
    /// This raises the flag if the pin is already at the level which follows that edge.
    fn set_edge(self, edge: Option<Edge>) {
        let rising = matches!(edge, Some(Edge::Rising | Edge::Both));
        let falling = matches!(edge, Some(Edge::Falling | Edge::Both));
        let select = |edges: u16, selected: bool| match selected {
            true => edges | self.mask(),
            false => edges & !self.mask(),
        };
        GPIO.extirise()
            .modify(|w| w.set_extirise(select(w.extirise(), rising)));
        GPIO.extifall()
            .modify(|w| w.set_extifall(select(w.extifall(), falling)));
    }

    fn edge(self) -> Option<Edge> {
        let rising = GPIO.extirise().read().extirise() & self.mask() != 0;
        let falling = GPIO.extifall().read().extifall() & self.mask() != 0;
        match (rising, falling) {
            (true, true) => Some(Edge::Both),
            (true, false) => Some(Edge::Rising),
            (false, true) => Some(Edge::Falling),
            (false, false) => None,
        }
    }
}

impl TryFrom<u8> for Id {
    type Error = Error;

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
            _ => Err(Error::InvalidExiValue(value)),
        }
    }
}

/// External Interrupt Edge
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Edge {
    /// Rising edge
    Rising,
    /// Falling edge
    Falling,
    /// Both Rising and Falling edges
    Both,
}
