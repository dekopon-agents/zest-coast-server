//! Counters for /metrics.
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

macro_rules! stats {
    ($($name:ident $kind:ident $help:literal,)*) => {
        #[derive(Default)]
        pub struct Stats { $(pub $name: AtomicU64,)* pub round_trips: Trips }

        impl Stats {
            pub fn text(&self) -> String {
                let mut out = String::new();
                $(
                    let name = concat!("zest_", stringify!($name));
                    // Writing to a String can't fail.
                    writeln!(out, "# HELP {name} {}\n# TYPE {name} {}\n{name} {}", $help, stringify!($kind), self.$name.load(Relaxed)).ok();
                )*
                self.round_trips.write(&mut out);
                out
            }
        }
    };
}

stats! {
    rooms gauge "Rooms open now.",
    players gauge "Players connected now.",
    players_away gauge "Players gone or with the page hidden now, their seats kept.",
    voices gauge "Players in voice chat now.",
    sockets gauge "Sockets open now, seated or not, for voice included.",
    rooms_opened_total counter "Rooms opened.",
    messages_in_total counter "Messages received.",
    messages_out_total counter "Messages sent.",
    bytes_out_total counter "Bytes sent, before framing and encryption.",
    dropped_total counter "Messages dropped for coming too fast.",
    refused_total counter "Sockets turned away.",
    hung_up_total counter "Sockets closed for sending nonsense.",
    slow_total counter "Players dropped for not reading what they were sent.",
    items_skipped_total counter "Items not passed on to a player who was behind.",
    signals_total counter "Notes passed on between two voices, or lost because one had gone.",
    late_beats_total counter "Room beats more than 10 ms late.",
}

pub fn add(counter: &AtomicU64, by: usize) {
    counter.fetch_add(by as u64, Relaxed);
}

/// The most milliseconds in each bucket, and the same in seconds. One more bucket holds the rest.
const BUCKETS: [(u64, &str); 5] = [
    (50, "0.05"),
    (100, "0.1"),
    (200, "0.2"),
    (400, "0.4"),
    (1000, "1"),
];

/// How long packets took to be acknowledged.
#[derive(Default)]
pub struct Trips {
    buckets: [AtomicU64; BUCKETS.len() + 1],
    ms: AtomicU64,
}

impl Trips {
    pub fn add(&self, ms: u64) {
        let at = BUCKETS.iter().position(|(most, _)| ms <= *most);
        self.buckets[at.unwrap_or(BUCKETS.len())].fetch_add(1, Relaxed);
        self.ms.fetch_add(ms, Relaxed);
    }

    fn write(&self, out: &mut String) {
        let name = "zest_round_trip_seconds";
        writeln!(out, "# HELP {name} From sending a player a packet to hearing that it came, up to a thirtieth of a second of it the browser's own wait.\n# TYPE {name} histogram").ok();
        let mut count = 0;
        let most = BUCKETS.iter().map(|(_, seconds)| *seconds).chain(["+Inf"]);
        for (bucket, most) in self.buckets.iter().zip(most) {
            count += bucket.load(Relaxed);
            writeln!(out, "{name}_bucket{{le=\"{most}\"}} {count}").ok();
        }
        let ms = self.ms.load(Relaxed);
        writeln!(
            out,
            "{name}_sum {}.{:03}\n{name}_count {count}",
            ms / 1000,
            ms % 1000
        )
        .ok();
    }
}

/// Counts something for as long as it lives.
pub struct Held<'a> {
    gauge: &'a AtomicU64,
    held: u64,
}

impl<'a> Held<'a> {
    pub fn none(gauge: &'a AtomicU64) -> Self {
        Self { gauge, held: 0 }
    }

    pub fn new(gauge: &'a AtomicU64) -> Self {
        let mut held = Self::none(gauge);
        held.set(1);
        held
    }

    /// How many this one stands for from now on.
    pub fn set(&mut self, count: u64) {
        if count > self.held {
            self.gauge.fetch_add(count - self.held, Relaxed);
        } else {
            self.gauge.fetch_sub(self.held - count, Relaxed);
        }
        self.held = count;
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.set(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_add_up_from_the_quickest() {
        let stats = Stats::default();
        for ms in [0, 50, 51, 999, 60_000] {
            stats.round_trips.add(ms);
        }
        let text = stats.text();
        let (_, trips) = text.split_once("histogram\n").unwrap();
        assert_eq!(
            trips,
            "zest_round_trip_seconds_bucket{le=\"0.05\"} 2
zest_round_trip_seconds_bucket{le=\"0.1\"} 3
zest_round_trip_seconds_bucket{le=\"0.2\"} 3
zest_round_trip_seconds_bucket{le=\"0.4\"} 3
zest_round_trip_seconds_bucket{le=\"1\"} 4
zest_round_trip_seconds_bucket{le=\"+Inf\"} 5
zest_round_trip_seconds_sum 61.100
zest_round_trip_seconds_count 5
"
        );
    }

    #[test]
    fn a_gauge_gives_back_what_it_held() {
        let gauge = AtomicU64::new(5);
        let mut held = Held::new(&gauge);
        for (count, total) in [(3, 8), (3, 8), (1, 6), (0, 5), (2, 7)] {
            held.set(count);
            assert_eq!(gauge.load(Relaxed), total);
        }
        drop(held);
        assert_eq!(gauge.load(Relaxed), 5);
    }
}
