//! What DEFLATE costs for messages like those of a live server.
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

struct Counting;
static HELD: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size(), Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(at, layout)
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const WORDS: [&str; 24] = [
    "clock", "wall", "chair", "table", "antique", "silver", "small", "large", "restored", "original", "walnut", "oak",
    "signed", "early", "late", "century", "with", "and", "without", "case", "brass", "painted", "rare", "pair",
];

/// One changed object, as `{"stream":..,"seq":..,"data":{..}}`, about `size` long.
fn event(random: &mut Random, seq: u64, size: usize) -> Vec<u8> {
    let mut text = format!(
        "{{\"stream\":\"4be1c06d92f3a857\",\"seq\":{seq},\"data\":{{\"id\":\"lot-{}\",\"price\":{},\"leader\":\"user-{:x}\"",
        random.next() % 5000, random.next() % 1_000_000, random.next() & 0xffff_ffff
    );
    let mut field = 0;
    while text.len() + 4 < size {
        field += 1;
        match field % 4 {
            0 => text += &format!(",\"changed_at\":{}", 1_798_000_000_000 + random.next() % 1_000_000_000),
            1 => {
                text += ",\"title\":\"";
                for _ in 0..4 + random.next() % 6 {
                    text += WORDS[(random.next() % 24) as usize];
                    text += " ";
                }
                text += "\"";
            }
            2 => text += &format!(",\"token\":\"{:016x}\"", random.next()),
            _ => text += &format!(",\"visible\":{},\"bids\":{}", random.next() % 2 == 0, random.next() % 90),
        }
    }
    text += "}}";
    text.into_bytes()
}

fn deflate(state: &mut Compress, input: &[u8], out: &mut Vec<u8>, reset: bool) -> usize {
    if reset {
        state.reset();
    }
    out.clear();
    out.reserve(input.len() + 64);
    let before = state.total_in();
    loop {
        let read = (state.total_in() - before) as usize;
        state.compress_vec(&input[read..], out, FlushCompress::Sync).unwrap();
        if (state.total_in() - before) as usize == input.len() && out.len() < out.capacity() {
            break;
        }
        out.reserve(256);
    }
    assert!(out.ends_with(&[0, 0, 0xff, 0xff]));
    out.len() - 4
}

fn main() {
    println!("backend {}", if cfg!(feature = "zrs") { "zlib-rs" } else { "miniz_oxide" });
    let held = HELD.load(Ordering::Relaxed);
    let mut state = Compress::new(Compression::new(1), false);
    let mut sink = Vec::new();
    deflate(&mut state, b"{}", &mut sink, false);
    let one = HELD.load(Ordering::Relaxed) - held - sink.capacity();
    let held = HELD.load(Ordering::Relaxed);
    let mut inflate = Decompress::new(false);
    inflate.decompress(&sink, &mut [0; 64], FlushDecompress::Sync).unwrap();
    println!("state bytes: compress {one}, decompress {}", HELD.load(Ordering::Relaxed) - held);
    println!("| size | level | each alone % | with history % | µs to deflate | µs to inflate | µs to copy |\n|-|-|-|-|-|-|-|");
    for size in [150, 500, 1024, 4096, 16 * 1024, 64 * 1024] {
        for level in [1, 6] {
            let mut random = Random(0x9e37_79b9_7f4a_7c15);
            let count = (4_000_000 / size).clamp(60, 4000);
            let events: Vec<_> = (0..count).map(|seq| event(&mut random, seq as u64, size)).collect();
            let total: usize = events.iter().map(Vec::len).sum();
            let mut alone = Compress::new(Compression::new(level), false);
            let mut history = Compress::new(Compression::new(level), false);
            let mut out = Vec::with_capacity(size * 2);
            let shared: usize = events.iter().map(|event| deflate(&mut history, event, &mut out, false)).sum();
            let mut best = [f64::MAX; 3];
            let mut small = 0;
            for _ in 0..7 {
                let start = Instant::now();
                small = events.iter().map(|event| black_box(deflate(&mut alone, event, &mut out, true))).sum();
                best[0] = best[0].min(start.elapsed().as_secs_f64());
                let packed: Vec<_> = events
                    .iter()
                    .map(|event| {
                        deflate(&mut alone, event, &mut out, true);
                        out.clone()
                    })
                    .collect();
                let mut text = Vec::with_capacity(size * 2);
                let start = Instant::now();
                for packed in &packed {
                    inflate.reset(false);
                    text.clear();
                    inflate.decompress_vec(packed, &mut text, FlushDecompress::Sync).unwrap();
                    black_box(&text);
                }
                best[1] = best[1].min(start.elapsed().as_secs_f64());
                let start = Instant::now();
                for event in &events {
                    text.clear();
                    text.extend_from_slice(black_box(event));
                    black_box(&text);
                }
                best[2] = best[2].min(start.elapsed().as_secs_f64());
            }
            let each = |seconds: f64| seconds * 1e6 / count as f64;
            println!(
                "| {} | {level} | {:.0} | {:.0} | {:.2} | {:.2} | {:.3} |",
                total / count,
                small as f64 * 100.0 / total as f64,
                shared as f64 * 100.0 / total as f64,
                each(best[0]), each(best[1]), each(best[2]),
            );
        }
    }
}
