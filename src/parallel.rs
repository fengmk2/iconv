//! Parallel UTF-8 and double-byte conversions for sustained large messages on Apple Silicon.
//! The calling thread handles one segment. Concurrent callers never wait
//! for a pool slot. They use the serial path if the pool is in use.
use crate::multibyte::{pair_blocks, string_view::write_full, UTF8};
use crate::utf8::vector;
#[cfg(not(test))]
use napi::Env;
use std::arch::aarch64::*;
use std::cell::Cell;
use std::mem::MaybeUninit;
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const PARTS: usize = 4;
const BURST: Duration = Duration::from_micros(500);
const WAIT: Duration = Duration::from_micros(12);
static POOL: Mutex<Vec<Helper>> = Mutex::new(Vec::new());
static HOSTS: AtomicUsize = AtomicUsize::new(0);

// Node Workers share the addon. Count environments, including those
// that use the optional string adapter, and join the helpers before
// unloading the library. Registration never starts a thread.
#[cfg(not(test))]
#[napi_derive::napi(module_exports)]
fn attach(env: Env) -> napi::Result<()> {
    use std::sync::atomic::Ordering::AcqRel;
    if env
        .add_env_cleanup_hook((), |()| {
            if HOSTS.fetch_sub(1, AcqRel) == 1 {
                let old = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
                drop(old);
            }
        })
        .is_ok()
    {
        HOSTS.fetch_add(1, Release);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Format {
    Utf8,
    Pairs(&'static [u8; 65536]),
}

// Keep the workers' writes on different cache lines.
#[repr(align(128))]
struct Segment<'a> {
    work: Work<'a>,
    written: Option<usize>,
}

enum Work<'a> {
    Decode(Format, &'a [u8], &'a mut [MaybeUninit<u16>]),
    Encode(usize, &'a [u16], &'a mut [MaybeUninit<u8>]),
}

impl Segment<'_> {
    fn run(&mut self) {
        self.written = match &mut self.work {
            Work::Decode(Format::Utf8, input, dst) => vector::run::<true>(input, dst),
            Work::Decode(Format::Pairs(table), input, dst) => {
                pair_blocks::segment(input, table, dst)
            }
            Work::Encode(id, units, dst) => Some(write_full(units, dst, *id)),
        }
    }

    // SAFETY: the caller keeps this segment alive and does not access it
    // until Join observes the helper is done, even on an early return.
    unsafe fn dispatch(&mut self, helper: Option<&Helper>) {
        if let Some(helper) = helper {
            helper.slot.complete.store(false, Relaxed);
            helper
                .slot
                .job
                .store(std::ptr::from_mut(self).cast(), Release);
            if helper.slot.sleeping.load(Acquire) {
                helper.handle.as_ref().unwrap().thread().unpark();
            }
        } else {
            self.run();
        }
    }
}

// The helpers poll separate cache lines on Apple Silicon.
#[repr(align(128))]
struct Slot {
    job: AtomicPtr<()>,
    complete: AtomicBool,
    sleeping: AtomicBool,
    stop: AtomicBool,
}

impl Slot {
    fn new() -> Self {
        Self {
            job: AtomicPtr::new(std::ptr::null_mut()),
            complete: AtomicBool::new(true),
            sleeping: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        }
    }

    // Either the helper or the caller can claim pending work. Taking the
    // pointer only grants exclusive access. The owner must separately
    // publish completion before the caller may reuse the segment.
    #[inline]
    fn run_pending(&self) -> bool {
        if self.job.load(Relaxed).is_null() {
            return false;
        }
        let job = self.job.swap(std::ptr::null_mut(), Acquire);
        if job.is_null() {
            return false;
        }
        // SAFETY: Exactly one swap can take each pointer published by
        // dispatch. Join keeps its segment and buffers alive until the
        // Release store below, including on early return or unwinding.
        let part = unsafe { &mut *job.cast::<Segment<'_>>() };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| part.run()));
        self.complete.store(true, Release);
        true
    }
}

fn run(slot: Arc<Slot>) {
    'jobs: loop {
        // Poll briefly between adjacent calls, then wait for a wake-up.
        let start = Instant::now();
        loop {
            for _ in 0..64 {
                if slot.run_pending() {
                    continue 'jobs;
                }
                std::hint::spin_loop();
            }
            if slot.stop.load(Acquire) {
                return;
            }
            if start.elapsed() >= WAIT {
                slot.sleeping.store(true, Release);
                // A missed wake-up cannot stall the caller. It will take
                // back this job if no helper is available during the join.
                if slot.job.load(Acquire).is_null() {
                    thread::park();
                }
                slot.sleeping.store(false, Release);
                continue 'jobs;
            }
        }
    }
}

struct Helper {
    slot: Arc<Slot>,
    handle: Option<JoinHandle<()>>,
}

impl Helper {
    fn new() -> Option<Self> {
        let slot = Arc::new(Slot::new());
        let shared = slot.clone();
        let handle = thread::Builder::new()
            .name("iconv codec".into())
            .stack_size(512 * 1024)
            .spawn(move || run(shared))
            .ok()?;
        Some(Self {
            slot,
            handle: Some(handle),
        })
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.slot.stop.store(true, Release);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

struct Join<'a>(&'a [Helper]);

impl Drop for Join<'_> {
    fn drop(&mut self) {
        // The caller has finished its own slice. Pick up any work that
        // has not started before waiting for helpers already in flight.
        let mut waiting = false;
        for h in self.0.iter().rev() {
            if !h.slot.complete.load(Acquire) && !h.slot.run_pending() {
                waiting = true;
            }
        }
        if !waiting {
            return;
        }
        for h in self.0 {
            let mut count = 0;
            while !h.slot.complete.load(Acquire) {
                std::hint::spin_loop();
                count += 1;
                if count == 1024 {
                    thread::yield_now();
                    count = 0;
                }
            }
        }
    }
}

pub(crate) fn utf8(input: &[u8], out: &mut Vec<u16>) -> Option<bool> {
    if input.len() < 48 * 1024 {
        return None;
    }
    attempt(input, out, Format::Utf8)
}

pub(crate) fn pairs(input: &[u8], out: &mut Vec<u16>, table: &'static [u8; 65536]) -> bool {
    input.len() >= 24 * 1024 && attempt(input, out, Format::Pairs(table)) == Some(true)
}

fn attempt(input: &[u8], out: &mut Vec<u16>, format: Format) -> Option<bool> {
    let guard = acquire(PARTS - 1)?;
    Some(decode(&guard, input, out, format))
}

fn acquire(count: usize) -> Option<std::sync::MutexGuard<'static, Vec<Helper>>> {
    // Isolated requests avoid thread creation and wake-up costs. Remember
    // only the time of the previous large call on this thread.
    thread_local! {static LAST: Cell<Option<Instant>> = const {Cell::new(None)};}
    let now = Instant::now();
    if LAST
        .with(|last| last.replace(Some(now)))
        .is_none_or(|t| now.duration_since(t) > BURST)
    {
        return None;
    }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| thread::available_parallelism().is_ok_and(|n| n.get() >= 6)) {
        return None;
    }
    let mut pool = POOL.try_lock().ok()?;
    if HOSTS.load(Acquire) == 0 {
        return None;
    }
    if pool.len() < count {
        let workers = (pool.len()..count)
            .map(|_| Helper::new())
            .collect::<Option<Vec<_>>>()?;
        pool.extend(workers);
    }
    Some(pool)
}

// Encoding needs no width scan. Each half gets its worst-case capacity
// in a fresh allocation, then we close the unused gap with one move.
// The default encoders here have only one possible two-unit input, a
// high surrogate followed by a low surrogate.
pub(crate) fn encode(input: &[u16], output: &mut [MaybeUninit<u8>], id: usize) -> Option<usize> {
    if input.len() < 12 * 1024 {
        return None;
    }
    let pool = acquire(1)?;
    encode_halves(&pool[0], input, output, id)
}

fn encode_halves(
    helper: &Helper,
    input: &[u16],
    output: &mut [MaybeUninit<u8>],
    id: usize,
) -> Option<usize> {
    // Start on a whole group for both vector encoders. Move one
    // unit to the right if that would split a surrogate pair.
    let mut mid = (input.len() / 2) / 48 * 48;
    if mid == 0 {
        return None;
    }
    if input[mid - 1] & 0xfc00 == 0xd800 && input[mid] & 0xfc00 == 0xdc00 {
        mid += 1;
    }
    let boundary = mid * if id == UTF8 { 3 } else { 2 };
    let (left, right) = output.split_at_mut(boundary);
    let mut part = Segment {
        work: Work::Encode(id, &input[..mid], left),
        written: None,
    };
    let join = Join(std::slice::from_ref(helper));
    // SAFETY: Join runs before the segment and either half of the
    // output can be reused. The calling thread touches only the right half.
    unsafe {
        part.dispatch(Some(helper));
    }
    let second = write_full(&input[mid..], right, id);
    drop(join);
    let first = part.written?;
    if first != boundary {
        output.copy_within(boundary..boundary + second, first);
    }
    Some(first + second)
}

// Earlier helpers can process larger pieces while the caller sizes
// the remaining segments. The last helper has the least head start
// and still needs to claim the job. The caller takes the final quarter.
const CUTS: [usize; PARTS - 1] = [29, 53, 75];

fn decode(pool: &[Helper], input: &[u8], out: &mut Vec<u16>, format: Format) -> bool {
    out.reserve(input.len());
    let mut space = out.spare_capacity_mut();
    let mut jobs: [Segment; PARTS] = std::array::from_fn(|_| Segment {
        work: Work::Decode(format, &[], &mut []),
        written: None,
    });
    // Declare this guard after the stack array. It must finish all workers
    // before the array, input, or exclusive output slices may be reused.
    let join = Join(pool);
    let mut start = 0;
    for (k, piece) in jobs.iter_mut().enumerate() {
        // Only the first three segments need exact widths. The final
        // segment can use the remaining byte count as an upper bound.
        let (end, need) = if let Some(&percent) = CUTS.get(k) {
            let target = input.len() * percent / 100;
            match format {
                Format::Utf8 => {
                    let mut end = target;
                    while input.get(end).is_some_and(|b| b & 0xc0 == 0x80) {
                        end += 1;
                        if end > target + 3 {
                            return false;
                        }
                    }
                    (end, width(&input[start..end]).min(end - start))
                }
                Format::Pairs(_) => {
                    let (used, size) = pair_blocks::segment_size(&input[start..], target - start);
                    (start + used, size)
                }
            }
        } else {
            (input.len(), input.len() - start)
        };
        let bytes = &input[start..end];
        start = end;
        let (dst, right) = space.split_at_mut(need);
        space = right;
        piece.work = Work::Decode(format, bytes, dst);
        // SAFETY: The join guard above outlives the loop, and is dropped
        // before the jobs array. The loop never revisits a published job.
        unsafe {
            piece.dispatch(pool.get(k));
        }
    }
    drop(join);
    let mut n = 0;
    for (i, job) in jobs.into_iter().enumerate() {
        let (Some(written), Work::Decode(_, _, dst)) = (job.written, job.work) else {
            return false;
        };
        if written > dst.len() || (i + 1 != PARTS && written != dst.len()) {
            return false;
        }
        n += written;
    }
    // SAFETY: Each worker initialized all its assigned units, except the
    // final segment which initialized exactly its reported prefix. Invalid
    // input returns false with the original vector length unchanged.
    unsafe {
        out.set_len(out.len() + n);
    }
    true
}

// Valid headers account for one lane, or two for supplementary characters.
// Validate independently in the decoder before exposing the output.
fn width(input: &[u8]) -> usize {
    const WIDTH: [u8; 16] = [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 2];
    let (blocks, rest) = input.as_chunks::<1024>();
    let mut count = 0;
    // SAFETY: Each vector load uses a whole 16- or 64-byte chunk.
    // A 1024-byte block contributes at most 128 per byte lane. The
    // pairwise sums of 128 blocks fit in each 16-bit accumulator.
    unsafe {
        let table = vld1q_u8(WIDTH.as_ptr());
        for group in blocks.chunks(128) {
            let mut total = vdupq_n_u16(0);
            for c in group {
                let mut u0 = vdupq_n_u8(0);
                let mut u1 = vdupq_n_u8(0);
                let mut u2 = vdupq_n_u8(0);
                let mut u3 = vdupq_n_u8(0);
                for p in c.as_chunks::<64>().0 {
                    let xs = vld1q_u8_x4(p.as_ptr());
                    u0 = vaddq_u8(u0, vqtbl1q_u8(table, vshrq_n_u8::<4>(xs.0)));
                    u1 = vaddq_u8(u1, vqtbl1q_u8(table, vshrq_n_u8::<4>(xs.1)));
                    u2 = vaddq_u8(u2, vqtbl1q_u8(table, vshrq_n_u8::<4>(xs.2)));
                    u3 = vaddq_u8(u3, vqtbl1q_u8(table, vshrq_n_u8::<4>(xs.3)));
                }
                total = vpadalq_u8(total, vaddq_u8(vaddq_u8(u0, u1), vaddq_u8(u2, u3)));
            }
            count += vaddlvq_u16(total) as usize;
        }
        let (chunks, more) = rest.as_chunks::<16>();
        let mut tail = vdupq_n_u8(0);
        for p in chunks {
            tail = vaddq_u8(
                tail,
                vqtbl1q_u8(table, vshrq_n_u8::<4>(vld1q_u8(p.as_ptr()))),
            )
        }
        count += vaddlvq_u8(tail) as usize;
        for byte in more {
            count += WIDTH[(byte >> 4) as usize] as usize;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_finishes_unclaimed_segments_once() {
        // Model a helper that has not been scheduled yet. No timing or
        // actual worker is needed for this handoff.
        let helper = Helper {
            slot: Arc::new(Slot::new()),
            handle: None,
        };
        let mut output = [MaybeUninit::new(0u16); 2];
        for (bytes, expected) in [
            ("中".as_bytes(), Some(1)),
            (b"\xf0\x90".as_slice(), None),
            ("😃".as_bytes(), Some(2)),
        ] {
            let mut part = Segment {
                work: Work::Decode(Format::Utf8, bytes, &mut output),
                written: None,
            };
            let join = Join(std::slice::from_ref(&helper));
            // SAFETY: The guard joins before part or output are reused.
            unsafe { part.dispatch(Some(&helper)) };
            assert!(!helper.slot.complete.load(Acquire));
            drop(join);
            assert!(helper.slot.complete.load(Acquire));
            assert!(!helper.slot.run_pending());
            assert_eq!(part.written, expected);
        }
        // SAFETY: Both slots started initialized and the last call
        // successfully decoded the complete surrogate pair.
        assert_eq!(
            output.map(|unit| unsafe { unit.assume_init() }),
            [0xd83d, 0xde03]
        );
    }

    fn check(workers: &[Helper], input: &[u8]) {
        let mut out = vec![42];
        let expected = std::str::from_utf8(input);
        assert_eq!(
            decode(workers, input, &mut out, Format::Utf8),
            expected.is_ok()
        );
        assert_eq!(out[0], 42);
        if let Ok(text) = expected {
            assert!(text.encode_utf16().eq(out[1..].iter().copied()));
        } else {
            assert_eq!(out.len(), 1);
        }
    }

    #[test]
    fn encode_splits_and_output_compaction_match_serial() {
        let helper = Helper::new().unwrap();
        let mixed: Vec<_> = "a中b🌐c\0ЁÊ\u{0304}𠀀東京".encode_utf16().collect();
        for id in (0..=UTF8).filter(|&id| id != crate::multibyte::GB18030) {
            let width = if id == UTF8 { 3 } else { 2 };
            for len in [12288, 12289, 16381, 32768, 48000] {
                let mut text: Vec<_> = mixed.iter().copied().cycle().take(len).collect();
                let mid = len / 96 * 48;
                let capacity = len * width;
                let mut serial = vec![MaybeUninit::new(0); capacity];
                let mut output = vec![MaybeUninit::new(0xa5); capacity + 32];
                for pair in [
                    [0xd840, 0xdc00],
                    [0xd800, 0xd800],
                    [0xdfff, 0xdc00],
                    [0xd800, b'A' as u16],
                    [0x00ca, 0x0304],
                    [0, 0],
                    [0xdbff, 0xdfff],
                ] {
                    text[mid - 1..=mid].copy_from_slice(&pair);
                    let expected = write_full(&text, &mut serial, id);
                    let written =
                        encode_halves(&helper, &text, &mut output[16..16 + capacity], id).unwrap();
                    assert_eq!(written, expected);
                    // SAFETY: Both buffers started initialized. The encoders
                    // only modify their output regions with initialized bytes.
                    unsafe {
                        let bytes = |slots: &[MaybeUninit<u8>]| {
                            slots.iter().map(|b| b.assume_init()).collect::<Vec<_>>()
                        };
                        assert_eq!(bytes(&serial[..expected]), bytes(&output[16..16 + written]));
                        assert_eq!(bytes(&output[..16]), [0xa5; 16]);
                        assert_eq!(bytes(&output[16 + capacity..]), [0xa5; 16]);
                    }
                }
            }
        }
    }

    #[test]
    fn count_large_and_partial_blocks() {
        for byte in [0x24, 0x80, 0xe0, 0xff] {
            let data = vec![byte; 3 * 131072 + 1023];
            let unit = match byte {
                0x80 => 0,
                0xff => 2,
                _ => 1,
            };
            for len in [
                0,
                1,
                15,
                16,
                17,
                1023,
                1024,
                65536,
                131071,
                131072,
                131073,
                data.len(),
            ] {
                assert_eq!(width(&data[..len]), len * unit);
            }
        }
    }

    #[test]
    fn malformed_segments_cannot_consume_the_tail_lookahead() {
        for len in 1..=256 {
            let mut input = vec![0x80; len];
            input[0] = 0xc2;
            for capacity in 0..=len.min(49) {
                let mut dst = vec![MaybeUninit::uninit(); capacity];
                let n = vector::run::<true>(&input, &mut dst);
                assert_eq!(n, (len == 2 && capacity >= 1).then_some(1));
            }
        }
    }

    #[test]
    fn split_double_byte_trails_and_invalid_pairs() {
        use crate::multibyte::gbk_pairs_for_test;
        let table = gbk_pairs_for_test();
        let workers: Vec<_> = (1..PARTS).map(|_| Helper::new().unwrap()).collect();
        for gap in 0..=70 {
            let mut data = Vec::new();
            let mut expected = vec![42];
            for i in 0..3600 {
                if i % (gap + 1) == gap {
                    data.push(b'X');
                    expected.push(u16::from(b'X'));
                }
                data.extend_from_slice(&[0xd6, 0xd0]);
                expected.push('中' as u16);
            }
            let mut out = vec![42];
            assert!(decode(&workers, &data, &mut out, Format::Pairs(table)));
            assert_eq!(out, expected);
            for percent in CUTS {
                let pos = data.len() * percent / 100;
                let mut invalid = data.clone();
                invalid[pos..pos + 4].copy_from_slice(&[0, 0x81, 0, 0]);
                out.truncate(1);
                assert!(!decode(&workers, &invalid, &mut out, Format::Pairs(table)));
                assert_eq!(out, [42]);
            }
        }
    }

    #[test]
    fn split_scalars_and_incomplete_runs() {
        let workers: Vec<_> = (1..PARTS).map(|_| Helper::new().unwrap()).collect();
        let all: String = (0..=0x10ffff).filter_map(char::from_u32).collect();
        check(&workers, all.as_bytes());
        for text in ["A", "è", "字", "🌐", "X日Ё🚃\0Z"] {
            let data = text.repeat(1400);
            for n in 0..=48 {
                check(&workers, &data.as_bytes()[..data.len() - n]);
            }
        }
        for percent in CUTS {
            for shift in 0..=4 {
                for scalar in [
                    "Z".as_bytes(),
                    "Љ".as_bytes(),
                    "㊙".as_bytes(),
                    "😆".as_bytes(),
                    b"\xef\xbb\xbf",
                    b"\xc0\x80",
                    b"\xe0\x80\x81",
                    b"\xed\xa0\x80",
                    b"\xf4\x90\x80\x80",
                    b"\xf0\x9f",
                    b"\x80\x80\x80\x80",
                ] {
                    let mut data = vec![b'A'; 2048 + shift];
                    let offset = data.len() * percent / 100 - shift;
                    data[offset..offset + scalar.len()].copy_from_slice(scalar);
                    check(&workers, &data);
                }
            }
        }
    }
}
