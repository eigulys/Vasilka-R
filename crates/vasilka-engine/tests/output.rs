use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    num::NonZeroU32,
};

use vasilka_core::{FrameMap, SourceFrame};
use vasilka_engine::{BLOCK_FRAMES, audition};

struct CountingAllocator;

thread_local! {
    static HEAP_CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_call() {
    let _ = HEAP_CALLS.try_with(|calls| {
        if let Some(count) = calls.get() {
            calls.set(Some(count + 1));
        }
    });
}

// Tracks allocations and frees on the calling thread only.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_call();
        // SAFETY: The caller of GlobalAlloc::alloc provides a valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_call();
        // SAFETY: The pointer and layout are forwarded to their original allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn checked_render(render: impl FnOnce()) {
    HEAP_CALLS.set(Some(0));
    render();
    let calls = HEAP_CALLS.replace(None);
    assert_eq!(calls, Some(0));
}

#[test]
fn renders_exact_pcm_and_timeline_across_variable_callbacks() {
    let (mut feed, mut output, mut spans) = audition(3, 8, 4, 9);
    let first = [[0.875, -0.75]; BLOCK_FRAMES];
    let second = [[0.5, 0.25]; 3];
    assert!(feed.try_push(SourceFrame(37), &first));
    assert!(feed.try_push(SourceFrame(293), &second));
    assert!(feed.try_finish());

    let mut short = [[0.0; 2]; 5];
    checked_render(|| output.render(&mut short));
    assert_eq!(short, first[..5]);

    let mut long = [[1.0; 2]; 513];
    checked_render(|| output.render(&mut long));
    let first_remaining = BLOCK_FRAMES - short.len();
    let audio_end = first_remaining + second.len();
    assert_eq!(long[..first_remaining], first[5..]);
    assert_eq!(long[first_remaining..audio_end], second);
    assert!(long[audio_end..].iter().all(|&frame| frame == [0.0; 2]));

    for (device, source, count) in [(0, 37, 5), (5, 42, first_remaining), (256, 293, 3)] {
        let span = spans.pop().unwrap();
        assert_eq!((span.epoch, span.generation), (4, 9));
        assert_eq!(span.device_frame, device);
        assert_eq!(span.source.frame, SourceFrame(source));
        assert_eq!(span.frames, count);
    }
    assert!(spans.pop().is_err());
    assert!(output.ended());
    assert_eq!(output.stats().audio_frames, 259);
    assert_eq!(output.stats().underrun_frames, 0);
    assert_eq!(output.stats().eof_silence_frames, 259);
}

#[test]
fn distinguishes_underrun_and_eof_with_full_telemetry() {
    let (mut feed, mut output, mut spans) = audition(1, 1, 1, 1);
    let pcm = [[0.5, -0.25]; 2];
    let mut target = [[1.0; 2]; 3];

    assert!(feed.try_push(SourceFrame(10), &pcm));
    assert!(!feed.try_finish());
    checked_render(|| output.render(&mut target));
    assert_eq!(target, [pcm[0], pcm[1], [0.0; 2]]);
    assert_eq!(output.stats().underrun_frames, 1);
    assert!(!output.ended());

    assert!(feed.try_push(SourceFrame(12), &pcm));
    checked_render(|| output.render(&mut target[..2]));
    assert_eq!(target[..2], pcm);
    assert_eq!(output.stats().dropped_spans, 1);
    assert_eq!(spans.pop().unwrap().source.frame, SourceFrame(10));

    assert!(feed.try_push(SourceFrame(14), &pcm));
    checked_render(|| output.render(&mut target[..2]));
    assert_eq!(spans.pop().unwrap().source.frame, SourceFrame(14));
    assert!(feed.try_finish());
    checked_render(|| output.render(&mut target));
    assert_eq!(target, [[0.0; 2]; 3]);
    assert_eq!(output.stats().underrun_frames, 1);
    assert_eq!(output.stats().eof_silence_frames, 3);
}

#[test]
fn maps_split_resampled_blocks_without_advancing_during_silence() {
    let source_rate = NonZeroU32::new(44_100).unwrap();
    let output_rate = NonZeroU32::new(48_000).unwrap();
    let map = FrameMap::new(SourceFrame(37), source_rate, output_rate);
    let (mut feed, mut output, mut spans) = audition(2, 4, 1, 1);
    assert!(feed.try_push_mapped(map, &[[0.25, 0.5]; 3]));
    let mut buffer = [[1.0; 2]; 5];
    checked_render(|| output.render(&mut buffer[..1]));
    checked_render(|| output.render(&mut buffer));
    assert_eq!(spans.pop().unwrap().source, map);
    let tail = spans.pop().unwrap();
    assert_eq!(tail.source.frame, SourceFrame(37));
    assert_eq!(tail.source.phase(), (44_100, output_rate));
    assert_eq!(tail.source.source_step(), (source_rate, output_rate));
    assert_eq!(tail.frames, 2);
    assert_eq!(output.stats().underrun_frames, 3);

    assert!(feed.try_push_mapped(map.advance(3).unwrap(), &[[0.25, 0.5]; 1]));
    checked_render(|| output.render(&mut buffer[..1]));
    let resumed = spans.pop().unwrap();
    assert_eq!(resumed.device_frame, 6);
    assert_eq!(resumed.source.frame, SourceFrame(39));
    assert_eq!(resumed.source.phase(), (36_300, output_rate));
}

#[test]
fn switches_seek_spans_across_a_thousand_generations() {
    use vasilka_engine::transport::transport;

    let (control, mut feeds, mut output, mut spans) = transport(1_000, 7, 4, 32);
    let pcm = [[0.75, -0.75]; 128];
    let mut buffer = [[0.0; 2]; 37];
    for generation in 1..=1001 {
        control.request(generation, false);
        feeds.acknowledge_retired();
        let slot = feeds.reserve(generation, generation != 1).unwrap();
        let start = SourceFrame(generation * 17);
        assert!(feeds.feed(slot).try_push(start, &pcm));
        feeds.publish(slot);
        let width = if generation % 2 == 0 { 34 } else { 37 };
        checked_render(|| output.render(&mut buffer[..width]));
        if generation == 1 {
            assert_eq!(buffer[0], pcm[0]);
        }
        let observed = std::iter::from_fn(|| spans.pop().ok())
            .find(|span| span.generation == generation)
            .unwrap();
        assert_eq!(observed.epoch, 7);
        assert_eq!(observed.source.frame, start);
        assert_eq!(
            observed.device_frame,
            output.stats().device_frames - width as u64 + if generation > 1 { 12 } else { 0 }
        );
        feeds.acknowledge_retired();
        checked_render(|| output.render(&mut []));
    }
    assert_eq!(output.stats().underrun_frames, 0);
}

#[test]
fn stops_pending_pcm_and_records_threshold_pause_and_take_without_allocations() {
    use vasilka_engine::{capture::capture, transport::transport};

    let (control, mut feeds, mut output, mut spans) = transport(1_000, 1, 4, 16);
    control.request(1, false);
    let slot = feeds.reserve(1, false).unwrap();
    assert!(feeds.feed(slot).try_push(SourceFrame(28), &[[0.5; 2]; 60]));
    feeds.publish(slot);
    control.request(2, true);
    let mut pcm = [[1.0; 2]; 19];
    checked_render(|| output.render(&mut pcm));
    assert_eq!(pcm, [[0.0; 2]; 19]);
    assert!(spans.pop().is_err());

    let (ctl, mut input, mut blocks) = capture(4, 5);
    ctl.arm(0.25);
    checked_render(|| input.push(&[[0.0; 2], [0.2; 2], [0.25; 2], [0.5; 2]]));
    ctl.pause();
    checked_render(|| input.push(&[[0.8; 2]; 2]));
    ctl.start();
    checked_render(|| input.push(&[[0.5; 2]; 5]));
    let first = blocks.pop().unwrap();
    let second = blocks.pop().unwrap();
    assert_eq!(
        (first.frames().len(), first.input_frame, first.new_take),
        (2, 2, true)
    );
    assert_eq!(
        (second.frames().len(), second.input_frame, second.new_take),
        (3, 6, true)
    );
    assert!(ctl.ended());
    assert_eq!(ctl.frames(), 5);
    assert_eq!(ctl.lost(), 0);
}

#[test]
fn pause_preserves_source_position_and_resume_uses_a_ramp() {
    use vasilka_engine::transport::transport;

    let (control, mut feeds, mut output, mut spans) = transport(1_000, 1, 4, 16);
    control.request(1, false);
    let slot = feeds.reserve(1, false).unwrap();
    assert!(feeds.feed(slot).try_push(SourceFrame(80), &[[0.8; 2]; 18]));
    assert!(feeds.finish(slot));
    feeds.publish(slot);

    let mut buffer = [[0.0; 2]; 8];
    checked_render(|| output.render(&mut buffer[..4]));
    assert_eq!(spans.pop().unwrap().source.frame, SourceFrame(80));
    control.pause(true);
    checked_render(|| output.render(&mut buffer));
    assert!(spans.pop().is_err());
    assert_eq!(output.stats().paused_frames, 8);

    control.pause(false);
    checked_render(|| output.render(&mut buffer));
    assert_eq!(spans.pop().unwrap().source.frame, SourceFrame(84));
    assert_eq!(buffer[0], [0.0; 2]);
    assert_eq!(buffer[7], [0.8; 2]);
    checked_render(|| output.render(&mut buffer));
    assert_eq!(spans.pop().unwrap().source.frame, SourceFrame(92));
    assert_eq!(control.completed(), 1);
    assert_eq!(output.stats().audio_frames, 18);
    assert_eq!(output.stats().eof_silence_frames, 2);
    assert_eq!(output.stats().underrun_frames, 0);
}
