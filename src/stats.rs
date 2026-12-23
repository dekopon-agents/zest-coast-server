//! Counters for /metrics.
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

macro_rules! stats {
    ($($name:ident $kind:ident $help:literal,)*) => {
        #[derive(Default)]
        pub struct Stats { $(pub $name: AtomicU64,)* }

        impl Stats {
            pub fn text(&self) -> String {
                let mut out = String::new();
                $(
                    let name = concat!("zest_", stringify!($name));
                    // Writing to a String can't fail.
                    writeln!(out, "# HELP {name} {}\n# TYPE {name} {}\n{name} {}", $help, stringify!($kind), self.$name.load(Relaxed)).ok();
                )*
                out
            }
        }
    };
}

stats! {
    rooms gauge "Rooms open now.",
    players gauge "Players connected now.",
    sockets gauge "Sockets open now, seated or not.",
    rooms_opened_total counter "Rooms opened.",
    messages_in_total counter "Messages received.",
    messages_out_total counter "Messages sent.",
    bytes_out_total counter "Bytes sent, before framing and encryption.",
    dropped_total counter "Messages dropped for coming too fast.",
    refused_total counter "Sockets turned away.",
    hung_up_total counter "Sockets closed for sending nonsense.",
    slow_total counter "Players dropped for not reading what they were sent.",
    late_beats_total counter "Room beats more than 10 ms late.",
}

pub fn add(counter: &AtomicU64, by: usize) {
    counter.fetch_add(by as u64, Relaxed);
}

/// Counts something for as long as it lives.
pub struct Held<'a>(&'a AtomicU64);

impl<'a> Held<'a> {
    pub fn new(gauge: &'a AtomicU64) -> Self {
        gauge.fetch_add(1, Relaxed);
        Self(gauge)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}
