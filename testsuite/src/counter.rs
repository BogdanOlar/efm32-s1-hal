//! Check for UARTs which lose bytes: they send and receive a counter

use cortex_m::peripheral::DWT;
use defmt::unwrap;
use efm32_s1_hal::usart::uart::Error;
use embassy_futures::join::join;
use embassy_time::{with_timeout, Duration};
use embedded_io_async::{Read, Write};

/// 0 to 255, over and over
pub static COUNTER: [u8; 3000] = {
    let mut bytes = [0; _];
    let mut i = 0;
    while i < bytes.len() {
        bytes[i] = i as u8;
        i += 1;
    }
    bytes
};

/// What a receiver got from a transmitter which sends [`COUNTER`]
#[derive(Default, defmt::Format)]
pub struct Statistics {
    pub reads: usize,
    pub bytes: usize,
    pub overruns: usize,
    /// Number of times when something is missing without an error in its place
    pub gaps: usize,
}

/// Send `count` bytes without a pause, and check what the receiver gets until nothing arrives for `silence`
///
/// The program calls `pause` with the number of reads after each of them.
pub async fn check_counter(
    tx: &mut impl Write<Error = Error>,
    rx: &mut impl Read<Error = Error>,
    count: usize,
    silence: Duration,
    mut pause: impl AsyncFnMut(usize),
) -> Statistics {
    let mut statistics = Statistics::default();
    join(
        async {
            let mut left = count;
            while left > 0 {
                // The next part continues at 0
                let count = left.min(COUNTER.len() / 256 * 256);
                unwrap!(tx.write_all(&COUNTER[..count]).await);
                left -= count;
            }
        },
        async {
            let mut next = Some(0);
            loop {
                let mut bytes = [0; 300];
                let read = with_timeout(silence, rx.read(&mut bytes));
                match read.await {
                    Ok(Ok(count)) => {
                        let expected = &COUNTER[usize::from(bytes[0])..][..count];
                        let is_missing = next.is_some_and(|next| next != bytes[0]);
                        if is_missing || bytes[..count] != *expected {
                            statistics.gaps += 1;
                        }
                        next = Some(bytes[count - 1].wrapping_add(1));
                        statistics.bytes += count;
                    }
                    Ok(Err(Error::Overrun)) => {
                        next = None;
                        statistics.overruns += 1;
                    }
                    Ok(Err(error)) => defmt::panic!("{} after {}", error, statistics),
                    Err(_) => break,
                }
                statistics.reads += 1;
                pause(statistics.reads).await;
            }
        },
    )
    .await;
    statistics
}

/// Wait for some core clock cycles, while other tasks run
pub async fn wait_cycles(cycles: u32) {
    let start = DWT::cycle_count();
    while DWT::cycle_count().wrapping_sub(start) < cycles {
        embassy_futures::yield_now().await;
    }
}
