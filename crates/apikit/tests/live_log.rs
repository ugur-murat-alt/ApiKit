//! A numbered log for servers that distribute their events themselves.
#![cfg(feature = "live")]
use apikit_rs::live::{Live, LiveError, LiveLimits, Log, ReadError, Restart, Share};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::Duration,
};

fn live(max_bytes: usize, share: Share) -> Live {
    Live::new(LiveLimits {
        max_bytes,
        share,
        ..LiveLimits::default()
    })
}

/// Append events of these sizes; each one's value is its number.
fn append(log: &Log<u64>, sizes: &[usize]) {
    log.append(|batch| {
        for size in sizes {
            batch.push(batch.next_seq(), *size);
        }
        Ok::<_, ()>(())
    })
    .unwrap();
}

/// The numbers of the events after `seq`, or why not.
fn after(log: &Log<u64>, seq: u64) -> Result<Vec<u64>, ReadError> {
    let stream = log.state().position.stream().to_owned();
    let page = log.read((&*stream, seq), usize::MAX, usize::MAX)?;
    assert!(page.events.iter().all(|(seq, value)| seq == value));
    assert!(!page.more);
    Ok(page.events.into_iter().map(|(seq, _)| seq).collect())
}

fn kept(log: &Log<u64>) -> (Option<u64>, usize, usize) {
    let state = log.state();
    (state.oldest, state.events, state.bytes)
}

const TOO_OLD: ReadError = ReadError::Restart(Restart::TooOld);

#[test]
fn a_batch_is_appended_as_a_whole_or_not_at_all() {
    let live = live(1 << 20, Share::Own);
    let log = live.log::<String>("rooms").open().unwrap();
    let numbers = log
        .append(|batch| {
            assert_eq!(batch.next_seq(), 1);
            let stream = batch.stream().to_owned();
            let seqs = ["a", "b", "c"].map(|text| batch.push(format!("{stream}/{text}"), 10));
            Ok::<_, ()>(seqs)
        })
        .unwrap();
    assert_eq!(numbers, [1, 2, 3]);
    let before = log.state();
    assert_eq!((before.position.seq(), before.oldest), (3, Some(1)));
    assert_eq!((before.events, before.bytes), (3, 30));

    let refused = log.append(|batch| {
        batch.push("lost".into(), 10);
        Err::<(), _>("the second cannot be encoded")
    });
    assert_eq!(refused, Err("the second cannot be encoded"));
    let panics = |log: &Log<String>| {
        let work = || log.append::<(), ()>(|batch| panic!("{}", batch.push("lost".into(), 10)));
        catch_unwind(AssertUnwindSafe(work)).unwrap_err()
    };
    panics(&log);
    assert_eq!((log.state(), live.bytes()), (before.clone(), 30));
    // Nor does an empty one change anything.
    log.append(|_| Ok::<_, ()>(())).unwrap();
    assert_eq!(log.state(), before);

    // The number of the failed ones is used by the next that succeeds.
    let next = log.append(|batch| Ok::<_, ()>(batch.push("d".into(), 1)));
    assert_eq!(next, Ok(4));
    let page = log.read(&before.position, 10, 10).unwrap();
    assert_eq!(page.events, [(4, "d".to_owned())]);
    assert_eq!(live.snapshot()[0].1.published, 4);
}

#[test]
fn two_writers_never_encode_for_the_same_number() {
    let log = live(1 << 20, Share::Own).log::<u64>("a").open().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..200 {
                    append(&log, &[1, 1, 1]);
                }
            });
        }
    });
    // The value was made from the number the closure saw.
    assert_eq!(after(&log, 2400 - 1024).unwrap().len(), 1024);
    assert_eq!(kept(&log), (Some(1377), 1024, 1024));
}

#[test]
fn a_reader_continues_or_hears_why_not() {
    let hub = live(1 << 20, Share::Own);
    let log = hub.log::<u64>("a").keep(4, 1 << 20).open().unwrap();
    let position = log.state().position;
    let page = log.read(&position, 10, 10).unwrap();
    assert_eq!((page.events.len(), page.more), (0, false));
    append(&log, &[10, 20, 30, 400, 50, 60]);

    let stream = position.stream();
    let read = |seq, events, bytes| {
        let page = log.read((stream, seq), events, bytes)?;
        assert_eq!(page.state, log.state());
        Ok((page.events.iter().map(|it| it.0).collect(), page.more))
    };
    // Bounded by events, by bytes, and by neither.
    assert_eq!(read(2, 1, 1000), Ok((vec![3], true)));
    assert_eq!(read(2, 0, 1000), Ok((vec![3], true)));
    assert_eq!(read(2, 10, 429), Ok((vec![3], true)));
    assert_eq!(read(2, 10, 430), Ok((vec![3, 4], true)));
    assert_eq!(read(2, 10, 540), Ok((vec![3, 4, 5, 6], false)));
    assert_eq!(read(6, 10, 0), Ok((vec![], false)));
    // Four reasons.
    let restart = |reason| Err(ReadError::Restart(reason));
    let too_large = ReadError::TooLarge { seq: 4, bytes: 400 };
    assert_eq!(read(3, 10, 399), Err(too_large));
    assert_eq!(read(1, 10, 1000), restart(Restart::TooOld));
    assert_eq!(read(7, 10, 1000), restart(Restart::Ahead));
    for other in ["", "7", "other:3", "::", ":3", &format!("{stream}:x")] {
        let page = log.read(other, 10, 1000);
        assert_eq!(page, Err(ReadError::Restart(Restart::StreamChanged)));
    }
    let text = format!("{stream}:5");
    assert_eq!(log.read(&*text, 10, 1000).unwrap().events, [(6, 6)]);
    assert_eq!(log.read(&log.state().position, 1, 0).unwrap().events, []);
    assert_eq!(
        serde_json::to_string(&Restart::TooOld).unwrap(),
        format!("\"{}\"", Restart::TooOld)
    );
}

#[test]
fn values_are_shared_and_not_copied() {
    let log = live(1 << 20, Share::Own)
        .log::<Arc<str>>("a")
        .open()
        .unwrap();
    let text: Arc<str> = "hello".into();
    log.append(|batch| Ok::<_, ()>(batch.push(text.clone(), 5)))
        .unwrap();
    let page = log.read((log.state().position.stream(), 0), 1, 5).unwrap();
    assert!(Arc::ptr_eq(&page.events[0].1, &text));
}

#[test]
fn an_event_without_room_takes_its_number_and_what_was_before_it() {
    let hub = live(1000, Share::Own);
    let log = hub.log::<u64>("a").keep(10, 100).open().unwrap();
    append(&log, &[10, 10]);
    append(&log, &[101]);
    assert_eq!(kept(&log), (None, 0, 0));
    assert_eq!((log.state().position.seq(), hub.bytes()), (3, 0));
    assert_eq!(after(&log, 2), Err(TOO_OLD));
    assert_eq!(after(&log, 3), Ok(vec![]));
    // At the beginning, in the middle and at the end of a batch.
    append(&log, &[101, 1, 1]);
    assert_eq!(kept(&log), (Some(5), 2, 2));
    append(&log, &[1, 1, usize::MAX, 1]);
    assert_eq!(kept(&log), (Some(10), 1, 1));
    assert_eq!(after(&log, 8), Err(TOO_OLD));
    assert_eq!(after(&log, 9), Ok(vec![10]));
    append(&log, &[1, usize::MAX]);
    assert_eq!((kept(&log), hub.bytes()), ((None, 0, 0), 0));
    // Of a batch that is too long as a whole the end stays.
    append(&log, &[1; 25]);
    assert_eq!(kept(&log), (Some(28), 10, 10));
    append(&log, &[40, 40, 40]);
    assert_eq!(kept(&log), (Some(39), 2, 80));
}

#[test]
fn a_reservation_does_not_depend_on_the_largest_event() {
    const LARGE: usize = 16 << 20;
    let hub = live(64 << 20, Share::Own);
    let open = |name, reserved| hub.log::<u64>(name).keep(1000, LARGE).reserve(reserved);
    let many: Vec<_> = (0..500).map(|_| open("many", 0).open().unwrap()).collect();
    assert_eq!(hub.bytes(), 0);
    append(&many[0], &[LARGE]);
    assert_eq!(after(&many[0], 0), Ok(vec![1]));
    let own = open("own", 4096).open().unwrap();
    assert_eq!(hub.bytes(), LARGE + 4096);
    append(&own, &[1000]);
    assert_eq!(hub.bytes(), LARGE + 4096);
    append(&own, &[4000]);
    assert_eq!(hub.bytes(), LARGE + 5000);
    // What nobody could keep is refused when the log is opened.
    let invalid = |log: Result<Log<u64>, _>| matches!(log, Err(LiveError::Invalid(_)));
    assert!(invalid(open("a", LARGE + 1).open()));
    assert!(invalid(hub.log("a").keep(0, 1).open()));
    assert!(invalid(hub.log("a b").open()));
    let full = hub.log::<u64>("a").keep(1, 48 << 20).reserve(48 << 20);
    assert_eq!(full.open().unwrap_err(), LiveError::Full);
}

#[test]
fn each_log_makes_room_only_with_its_own_events() {
    let hub = live(1000, Share::Own);
    let open = |name| hub.log::<u64>(name).keep(100, 1000).open().unwrap();
    let (quiet, busy, late) = (open("quiet"), open("busy"), open("late"));
    append(&quiet, &[100; 4]);
    for _ in 0..50 {
        append(&busy, &[100]);
        assert!(hub.bytes() <= 1000);
    }
    assert_eq!(kept(&quiet), (Some(1), 4, 400));
    assert_eq!(kept(&busy), (Some(45), 6, 600));
    // Nothing is left for a third, which is how it is told.
    append(&late, &[100]);
    assert_eq!(kept(&late), (None, 0, 0));
    assert_eq!(after(&late, 0), Err(TOO_OLD));
    // A log that ends gives its share back at once.
    drop(quiet);
    assert_eq!(hub.bytes(), 600);
    append(&late, &[100; 4]);
    assert_eq!((kept(&late), hub.bytes()), ((Some(2), 4, 400), 1000));
    drop((busy, late));
    assert_eq!(hub.bytes(), 0);
}

#[test]
fn the_oldest_event_of_all_logs_goes_first_when_told_so() {
    let hub = live(1000, Share::OldestFirst);
    let open = |name| hub.log::<u64>(name).keep(100, 1000);
    let (one, two) = (open("one").open().unwrap(), open("two").open().unwrap());
    let own = open("own").reserve(200).open().unwrap();
    append(&own, &[100, 100, 100]);
    for _ in 0..3 {
        append(&one, &[100]);
        append(&two, &[100]);
    }
    assert_eq!(hub.bytes(), 900);
    append(&two, &[200]);
    // The first of `own`, which had more than it has reserved.
    assert_eq!((kept(&own), hub.bytes()), ((Some(2), 2, 200), 1000));
    append(&two, &[100]);
    assert_eq!(kept(&one), (Some(2), 2, 200));
    append(&two, &[100]);
    assert_eq!(kept(&two), (Some(2), 5, 600));
    // A log may lose its newest event to others.
    append(&two, &[600]);
    assert_eq!(kept(&one), (None, 0, 0));
    assert_eq!(after(&one, 2), Err(TOO_OLD));
    assert_eq!(after(&one, 3), Ok(vec![]));
    assert_eq!(kept(&own), (Some(2), 2, 200));
    // What can never fit takes nothing from anybody else.
    append(&one, &[100]);
    let before = kept(&two);
    append(&one, &[900]);
    assert_eq!((kept(&one), kept(&two)), ((None, 0, 0), before));
    // A new reservation takes the room of kept events, but not of others.
    let late = open("late").reserve(700).open().unwrap();
    assert!(hub.bytes() <= 1000);
    assert_eq!(kept(&own), (Some(2), 2, 200));
    let no_room = open("late").reserve(200).open();
    assert_eq!(no_room.unwrap_err(), LiveError::Full);
    drop((one, two, own, late));
    assert_eq!(hub.bytes(), 0);
}

#[test]
fn events_are_bounded_like_bytes() {
    for share in [Share::Own, Share::OldestFirst] {
        let hub = Live::new(LiveLimits {
            max_events: 10,
            share,
            ..LiveLimits::default()
        });
        let quiet = hub.log::<u64>("quiet").open().unwrap();
        let busy = hub.log::<u64>("busy").open().unwrap();
        let own = hub.log::<u64>("own").reserve(100).open().unwrap();
        append(&quiet, &[0; 4]);
        append(&own, &[1; 2]);
        for _ in 0..30 {
            append(&busy, &[0]);
        }
        let events = [&quiet, &own, &busy].map(|log| log.state().events);
        let expected = match share {
            Share::Own => [4, 2, 4],
            Share::OldestFirst => [0, 1, 9],
        };
        assert_eq!(events, expected);
        let sample = hub.snapshot();
        let kept: u64 = sample.iter().map(|(_, sample)| sample.kept_events).sum();
        assert_eq!(kept, 10);
    }
}

#[test]
fn logs_appear_in_snapshots_and_metrics_beside_feeds() {
    let live = live(1 << 20, Share::Own);
    let one = live.log::<u64>("rooms").open().unwrap();
    let _two = live.log::<u64>("rooms").open().unwrap();
    let _feed = live.feed::<u64>("prices").open().unwrap();
    append(&one, &[7, 8]);
    let samples = live.snapshot();
    assert_eq!(samples.len(), 2);
    let (name, sample) = samples[1];
    assert_eq!((name, sample.feeds, sample.published), ("rooms", 2, 2));
    assert_eq!((sample.kept_events, sample.kept_bytes), (2, 15));
    live.record(&apikit_rs::core::metrics::Metrics::new(16).unwrap())
        .unwrap();
    drop(one);
    let sample = live.snapshot()[1].1;
    assert_eq!((sample.feeds, sample.kept_bytes), (1, 0));
    // Counters are cumulative.
    assert_eq!(sample.published, 2);
}

/// A slow function holds up other appends to its log and nobody else.
#[test]
fn neither_readers_nor_others_wait_for_the_function_of_an_append() {
    let hub = live(1000, Share::OldestFirst);
    let slow = hub.log::<u64>("slow").open().unwrap();
    let other = hub.log::<u64>("other").open().unwrap();
    append(&slow, &[500, 400]);
    let result = slow.append(|batch| {
        assert_eq!(batch.next_seq(), 3);
        // This needs room of the log that is being written.
        append(&other, &[300]);
        assert_eq!(kept(&slow), (Some(2), 1, 400));
        assert_eq!(after(&slow, 1), Ok(vec![2]));
        Ok::<_, ()>(batch.push(3, 1))
    });
    assert_eq!(result, Ok(3));
    // An append within an append is a mistake that shows, and harms nothing.
    let nested = || {
        slow.append(|_| {
            append(&slow, &[1]);
            Ok::<_, ()>(())
        })
    };
    let message = catch_unwind(AssertUnwindSafe(nested)).unwrap_err();
    let message = message.downcast_ref::<&str>().unwrap();
    assert!(message.contains("same log"), "{message}");
    append(&slow, &[1]);
    assert_eq!(after(&slow, 2), Ok(vec![3, 4]));
}

/// A value that uses the logs, or panics, when it is dropped.
#[derive(Clone)]
struct Loud(Arc<Option<Box<dyn Fn() + Send + Sync>>>);

impl Drop for Loud {
    fn drop(&mut self) {
        if let (1, Some(act)) = (Arc::strong_count(&self.0), &*self.0) {
            act();
        }
    }
}

#[test]
fn values_are_dropped_outside_of_all_locks() {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        for share in [Share::Own, Share::OldestFirst] {
            let hub = live(1000, share);
            let dropped = Arc::new(AtomicUsize::new(0));
            let logs: Arc<OnceLock<(Log<Loud>, Log<u64>)>> = Arc::default();
            let open = |name| hub.log::<Loud>(name).keep(3, 1000);
            let journal = hub.log::<u64>("journal").keep(5, 1000).open().unwrap();
            let _ = logs.set((open("loud").open().unwrap(), journal));
            let (loud, journal) = logs.get().unwrap();
            let value = || {
                let (logs, dropped) = (Arc::downgrade(&logs), dropped.clone());
                Loud(Arc::new(Some(Box::new(move || {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    let Some(logs) = logs.upgrade() else {
                        return;
                    };
                    let (loud, journal) = logs.get().unwrap();
                    loud.state();
                    append(journal, &[10]);
                    loud.append(|_| Ok::<_, ()>(())).unwrap();
                }))))
            };
            // Out of its own log, out of a failed batch, and pushed out by another.
            for _ in 0..5 {
                loud.append(|batch| Ok::<_, ()>(batch.push(value(), 100)))
                    .unwrap();
            }
            assert_eq!(dropped.load(Ordering::Relaxed), 2);
            loud.append(|batch| {
                batch.push(value(), 100);
                Err::<(), _>(())
            })
            .unwrap_err();
            loud.append(|batch| Ok::<_, ()>(batch.push(value(), 1001)))
                .unwrap();
            assert_eq!(dropped.load(Ordering::Relaxed), 7);
            loud.append(|batch| Ok::<_, ()>(batch.push(value(), 100)))
                .unwrap();
            append(journal, &[950]);
            let expected = if share == Share::Own { 7 } else { 8 };
            assert_eq!(dropped.load(Ordering::Relaxed), expected);
        }
        done.send(()).unwrap();
    });
    let finished = finished.recv_timeout(Duration::from_secs(20));
    finished.expect("no lock was held, and every number was right");
}

#[test]
fn a_panic_while_dropping_leaves_the_accounts_right() {
    let hub = live(1000, Share::OldestFirst);
    let loud = hub.log::<Loud>("loud").open().unwrap();
    let quiet = hub.log::<u64>("quiet").open().unwrap();
    for _ in 0..3 {
        let value = Loud(Arc::new(Some(Box::new(|| panic!("while dropping")))));
        loud.append(|batch| Ok::<_, ()>(batch.push(value, 300)))
            .unwrap();
    }
    for left in [2, 1, 0] {
        let work = || append(&quiet, &[310]);
        catch_unwind(AssertUnwindSafe(work)).unwrap_err();
        assert_eq!(loud.state().events, left);
        let used = loud.state().bytes + quiet.state().bytes;
        assert_eq!(hub.bytes(), used);
        assert!(used <= 1000);
    }
    append(&quiet, &[310]);
    assert_eq!(kept(&quiet), (Some(2), 3, 930));
}

/// Append, read, push out, open and end at once. Whatever a reader gets is
/// without a gap, and nothing is left over in the accounts.
#[test]
fn accounts_and_pages_are_right_while_everything_happens_at_once() {
    const MOST: usize = 20_000;
    for share in [Share::Own, Share::OldestFirst] {
        let hub = Live::new(LiveLimits {
            max_bytes: MOST,
            max_events: 300,
            share,
            ..LiveLimits::default()
        });
        let feed = hub.feed::<u64>("feed").max_event_bytes(100).open().unwrap();
        let feed_reserved = hub.bytes();
        let open = |index: usize| {
            let log = hub.log::<u64>("a").keep(40 + index, 5000);
            log.reserve(index * 100).open()
        };
        let logs: Vec<_> = (0..8)
            .map(|index| Mutex::new(Arc::new(open(index).unwrap())))
            .collect();
        let stop = AtomicBool::new(false);
        let pages = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let mut writers = Vec::new();
            for thread in 0..4_usize {
                let (logs, feed, open) = (&logs, &feed, &open);
                writers.push(scope.spawn(move || {
                    let mut random = thread + 1;
                    for round in 0..4000 {
                        random = random.wrapping_mul(6_364_136_223_846_793_005) + 1;
                        let index = (random >> 33) % logs.len();
                        let log = logs[index].lock().unwrap().clone();
                        append(&log, &[(random >> 40) % 900, 10, (random >> 50) % 90]);
                        feed.publish(&round).unwrap();
                        if round % 500 == 499 {
                            // The old one ends as soon as nobody uses it.
                            match open(index) {
                                Ok(new) => *logs[index].lock().unwrap() = Arc::new(new),
                                // What others keep does not make room for it.
                                Err(error) => {
                                    assert_eq!((error, share), (LiveError::Full, Share::Own));
                                }
                            }
                        }
                    }
                }));
            }
            for thread in 0..2 {
                let (logs, stop, pages) = (&logs, &stop, &pages);
                scope.spawn(move || {
                    let mut round = thread;
                    while !stop.load(Ordering::Relaxed) {
                        round += 1;
                        let log = logs[round % logs.len()].lock().unwrap().clone();
                        let state = log.state();
                        let from = state.oldest.unwrap_or(1) - 1;
                        let Ok(page) = log.read((state.position.stream(), from), 10, 3000) else {
                            continue;
                        };
                        for (index, (seq, value)) in page.events.iter().enumerate() {
                            assert_eq!((*seq, *value), (from + 1 + index as u64, *seq));
                        }
                        assert!(page.events.len() <= page.state.events);
                        pages.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let results: Vec<_> = writers.into_iter().map(|it| it.join()).collect();
            stop.store(true, Ordering::Relaxed);
            assert!(results.iter().all(Result::is_ok));
        });
        assert!(pages.into_inner() > 100);
        let logs: Vec<_> = logs
            .into_iter()
            .map(|log| log.into_inner().unwrap())
            .collect();
        let used: usize = (0..)
            .zip(&logs)
            .map(|(index, log)| log.state().bytes.max(index * 100))
            .sum();
        let feeds = hub.snapshot();
        let feed_bytes = feeds.iter().find(|it| it.0 == "feed").unwrap().1.kept_bytes as usize;
        // To the byte: neither lost nor counted twice.
        assert_eq!(hub.bytes(), used + feed_bytes.max(feed_reserved));
        assert!(hub.bytes() <= MOST);
        let events: u64 = feeds.iter().map(|(_, sample)| sample.kept_events).sum();
        assert!(events <= 300);
        drop(logs);
        assert_eq!(hub.snapshot()[0].1.feeds, 0);
        drop(feed);
        assert_eq!(hub.bytes(), 0);
    }
}

/// Both rules once more, written down as plainly as possible.
struct Model {
    most: (usize, usize),
    share: Share,
    logs: Vec<ModelLog>,
}

#[derive(Default)]
struct ModelLog {
    most: (usize, usize),
    reserved: (usize, usize),
    head: u64,
    dropped: u64,
    /// Number, bytes and age.
    events: Vec<(u64, usize, usize)>,
}

impl ModelLog {
    fn used(&self) -> (usize, usize) {
        (self.events.iter().map(|it| it.1).sum(), self.events.len())
    }
    fn charged(&self) -> (usize, usize) {
        let (bytes, events) = self.used();
        (bytes.max(self.reserved.0), events.max(self.reserved.1))
    }
    fn drop_oldest(&mut self) {
        self.dropped = self.events.remove(0).0;
    }
}

impl Model {
    fn sum(&self, of: impl Fn(&ModelLog) -> (usize, usize)) -> (usize, usize) {
        let add = |a: (usize, usize), b: (usize, usize)| (a.0 + b.0, a.1 + b.1);
        self.logs.iter().map(of).fold((0, 0), add)
    }

    /// What cannot be had for another log.
    fn taken(&self) -> (usize, usize) {
        match self.share {
            Share::Own => self.sum(ModelLog::charged),
            Share::OldestFirst => self.sum(|log| log.reserved),
        }
    }

    fn push(&mut self, index: usize, bytes: usize, age: usize) {
        let most = self.most;
        let fits = |model: &Self| {
            let log = &model.logs[index];
            let used = log.used();
            let needed = (used.0 + bytes, used.1 + 1);
            let own = match model.share {
                Share::Own => log.charged(),
                Share::OldestFirst => log.reserved,
            };
            let taken = model.taken();
            needed.0 <= log.most.0
                && needed.1 <= log.most.1
                && taken.0 - own.0 + needed.0.max(log.reserved.0) <= most.0
                && taken.1 - own.1 + needed.1.max(log.reserved.1) <= most.1
        };
        while !fits(self) && !self.logs[index].events.is_empty() {
            self.logs[index].drop_oldest();
        }
        let kept = fits(self);
        let log = &mut self.logs[index];
        log.head += 1;
        if kept {
            log.events.push((log.head, bytes, age));
        } else {
            log.dropped = log.head;
        }
    }

    fn trim(&mut self) {
        while self.share == Share::OldestFirst {
            let sum = self.sum(ModelLog::charged);
            let over = (sum.0 > self.most.0, sum.1 > self.most.1);
            let gives = |log: &&mut ModelLog| {
                let used = log.used();
                over.0 && used.0 > log.reserved.0 || over.1 && used.1 > log.reserved.1
            };
            let logs = self.logs.iter_mut().filter(gives);
            match logs.min_by_key(|log| log.events[0].2) {
                Some(log) => log.drop_oldest(),
                None => break,
            }
        }
    }
}

#[test]
fn logs_behave_like_a_plain_model_of_both_rules() {
    for seed in 1..=600_u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as usize % below
        };
        let share = [Share::Own, Share::OldestFirst][random(2)];
        let most = (300 + random(1500), [usize::MAX, 5 + random(20)][random(2)]);
        let hub = Live::new(LiveLimits {
            max_bytes: most.0,
            max_events: most.1,
            share,
            ..LiveLimits::default()
        });
        let mut logs = Vec::new();
        let mut model = Model {
            most,
            share,
            logs: Vec::new(),
        };
        for step in 0..150 {
            let at = format!("{share:?} {seed}/{step}");
            match random(12) {
                0 | 1 if logs.len() < 6 => {
                    let (events, bytes) = (1 + random(12), random(1500));
                    let reserve = [0, random(400).min(bytes)][random(2)];
                    let taken = model.taken();
                    let reserved = (reserve, usize::from(reserve > 0));
                    let fits = taken.0 + reserved.0 <= most.0 && taken.1 + reserved.1 <= most.1;
                    let log = hub.log::<u64>("a").keep(events, bytes);
                    let log = log.reserve(reserve).open();
                    assert_eq!(log.is_ok(), fits, "{at}");
                    if let Ok(log) = log {
                        logs.push(log);
                        model.logs.push(ModelLog {
                            most: (bytes, events),
                            reserved,
                            ..ModelLog::default()
                        });
                    }
                }
                2 if !logs.is_empty() => {
                    if random(3) == 0 {
                        let index = random(logs.len());
                        logs.remove(index);
                        model.logs.remove(index);
                    }
                }
                _ if !logs.is_empty() => {
                    let index = random(logs.len());
                    let sizes: Vec<_> = (0..random(6))
                        .map(|_| [random(150), random(2000)][usize::from(random(12) == 0)])
                        .collect();
                    append(&logs[index], &sizes);
                    // A batch ends like its events one after another.
                    for (number, bytes) in sizes.iter().enumerate() {
                        model.push(index, *bytes, step * 10 + number);
                    }
                }
                _ => {}
            }
            model.trim();
            for (log, expected) in logs.iter().zip(&model.logs) {
                let (state, used) = (log.state(), expected.used());
                assert_eq!(state.position.seq(), expected.head, "{at}");
                assert_eq!((state.bytes, state.events), used, "{at}");
                let from = random(expected.head as usize + 2) as u64;
                let numbers = expected.events.iter().map(|it| it.0);
                let numbers = match from {
                    _ if from > expected.head => Err(ReadError::Restart(Restart::Ahead)),
                    _ if from < expected.dropped => Err(TOO_OLD),
                    _ => Ok(numbers.filter(|seq| *seq > from).collect()),
                };
                assert_eq!(after(log, from), numbers, "{at}");
            }
            assert_eq!(hub.bytes(), model.sum(ModelLog::charged).0, "{at}");
        }
        drop(logs);
        assert_eq!(hub.bytes(), 0);
    }
}

/// Such a panic is the application's, but the work of the call is done.
#[test]
fn a_panic_while_dropping_leaves_whoever_needed_the_room_intact() {
    let hub = live(4000, Share::OldestFirst);
    let loud = hub.log::<Loud>("loud").open().unwrap();
    let fill = || {
        let value = Loud(Arc::new(Some(Box::new(|| panic!("while dropping")))));
        loud.append(|batch| Ok::<_, ()>(batch.push(value, 2300)))
            .unwrap();
    };
    fill();
    let open = || hub.log::<u64>("new").keep(10, 5000).reserve(2000).open();
    catch_unwind(AssertUnwindSafe(open)).unwrap_err();
    assert_eq!(hub.bytes(), 0);
    let sample = hub.snapshot().into_iter().find(|it| it.0 == "new");
    assert_eq!(sample.unwrap().1.feeds, 0);
    assert!(open().is_ok());

    let feed = hub.feed::<String>("feed").max_event_bytes(1000);
    let feed = feed.open().unwrap();
    fill();
    feed.publish(&"x".repeat(900)).unwrap();
    let publish = || feed.publish(&"x".repeat(900));
    catch_unwind(AssertUnwindSafe(publish)).unwrap_err();
    assert_eq!(feed.position().seq(), 2);
    assert_eq!(
        (loud.state().events, feed.publish(&"y".into()).is_ok()),
        (0, true)
    );
}
