//! What it costs to append one event to a log, by what has to make room.
//!
//! ```sh
//! cargo build --release -p apikit-auction --example log_cost
//! target/release/examples/log_cost 9     # rounds
//! ```
//!
//! 256 logs hold numbers that count 100 bytes each, so that the time is the
//! log's own. Every thread appends to all of them in turn, each from another
//! start. The conditions take turns in every round.
//!
//! The second table has two logs in use beside many at rest that have reserved more
//! than they need, under `OldestFirst` with the budget full.
use apikit::live::{Live, LiveLimits, Log, Share};
use std::time::{Duration, Instant};

#[allow(dead_code)] // This one needs no server.
mod driver;
use driver::{load_average, median};

const LOGS: usize = 256;
const BYTES: usize = 100;
/// What each log holds when the measurement begins.
const FILLED: usize = 1000;
const APPENDS: usize = 256_000;

#[derive(Clone, Copy)]
struct Condition {
    name: &'static str,
    /// Of the shared bytes, as events; `None` for more than is ever needed.
    shared: Option<usize>,
    /// The bound of each log.
    each: usize,
    share: Share,
}

const CONDITIONS: [Condition; 4] = [
    Condition {
        name: "room for all",
        shared: None,
        each: 1_000_000,
        share: Share::Own,
    },
    Condition {
        name: "the log is full",
        shared: None,
        each: FILLED,
        share: Share::Own,
    },
    Condition {
        name: "the budget is full, `Own`",
        shared: Some(LOGS * FILLED),
        each: 1_000_000,
        share: Share::Own,
    },
    Condition {
        name: "the budget is full, `OldestFirst`",
        shared: Some(LOGS * FILLED),
        each: 1_000_000,
        share: Share::OldestFirst,
    },
];

fn append(log: &Log<u64>) {
    let done = log.append(|batch| Ok::<_, ()>(batch.push(batch.next_seq(), BYTES)));
    std::hint::black_box(done).unwrap();
}

/// Nanoseconds of a thread for each append.
fn measure(condition: Condition, threads: usize) -> f64 {
    let live = Live::new(LiveLimits {
        max_bytes: condition.shared.map_or(usize::MAX / 2, |it| it * BYTES),
        share: condition.share,
        ..LiveLimits::default()
    });
    let logs: Vec<_> = (0..LOGS)
        .map(|_| {
            let log = live.log::<u64>("cost");
            log.keep(condition.each, usize::MAX / 2).open().unwrap()
        })
        .collect();
    for _ in 0..FILLED {
        logs.iter().for_each(append);
    }
    let times: Vec<Duration> = std::thread::scope(|scope| {
        let logs = &logs;
        let running: Vec<_> = (0..threads)
            .map(|thread| {
                scope.spawn(move || {
                    let start = Instant::now();
                    for index in 0..APPENDS / threads {
                        append(&logs[(index + thread * LOGS / threads) % LOGS]);
                    }
                    start.elapsed()
                })
            })
            .collect();
        running.into_iter().map(|it| it.join().unwrap()).collect()
    });
    if let Some(events) = condition.shared {
        assert_eq!(live.bytes(), events * BYTES);
    }
    let whole: Duration = times.iter().sum();
    whole.as_nanos() as f64 / (APPENDS / threads * threads) as f64
}

/// Nanoseconds for each append beside `resting` logs.
fn beside(resting: usize, max_events: usize) -> f64 {
    const RESERVED: usize = 4096;
    let live = Live::new(LiveLimits {
        max_bytes: resting * RESERVED + FILLED * BYTES,
        max_events,
        share: Share::OldestFirst,
        ..LiveLimits::default()
    });
    let open = |reserved| {
        let log = live.log::<u64>("cost").keep(1_000_000, usize::MAX / 2);
        log.reserve(reserved).open().unwrap()
    };
    let _resting: Vec<_> = (0..resting)
        .map(|_| {
            let log = open(RESERVED);
            append(&log);
            append(&log);
            log
        })
        .collect();
    let used = [open(0), open(0)];
    let turns = |count: usize| (0..count).for_each(|turn| append(&used[turn % 2]));
    turns(2 * FILLED);
    let start = Instant::now();
    turns(APPENDS / 10);
    start.elapsed().as_nanos() as f64 / (APPENDS / 10) as f64
}

fn main() {
    let rounds: usize = std::env::args()
        .nth(1)
        .map_or(9, |it| it.parse().expect("a number of rounds"));
    println!("load average before: {}", load_average().trim());
    println!("| Threads | Condition | ns | against room for all |\n|-|-|-|-|");
    for threads in [1, 4, 16] {
        let mut times = vec![Vec::new(); CONDITIONS.len()];
        for round in 0..rounds {
            for index in 0..CONDITIONS.len() {
                let index = (index + round) % CONDITIONS.len();
                times[index].push(measure(CONDITIONS[index], threads));
            }
        }
        for (condition, own) in CONDITIONS.iter().zip(&times) {
            let mut more: Vec<_> = own.iter().zip(&times[0]).map(|(a, b)| a - b).collect();
            more.sort_unstable_by(f64::total_cmp);
            println!(
                "| {threads} | {} | {:.0} | {:+.0} [{:+.0}, {:+.0}] |",
                condition.name,
                median(own.clone()),
                median(more.clone()),
                more[0],
                more[more.len() - 1],
            );
        }
    }
    println!("| Logs at rest | `max_events` unset, ns | set, ns |\n|-|-|-|");
    for resting in [100, 9000] {
        let mut times = [Vec::new(), Vec::new()];
        for _ in 0..rounds {
            times[0].push(beside(resting, usize::MAX));
            times[1].push(beside(resting, 1 << 30));
        }
        let [unset, set] = times.map(median);
        println!("| {resting} | {unset:.0} | {set:.0} |");
    }
    println!("load average after: {}", load_average().trim());
}
