//! Deterministic, self-contained benchmarks for the pager hot paths.
//!
//! Run with:
//!
//! ```text
//! cargo test --release --all-features benches::run_benchmarks -- --ignored --nocapture
//! ```

#[cfg(feature = "image")]
use crate::image::{DynamicImage, Image, ImageProtocol, ImageReplacement};
use crate::{LineNumbers, PagerState, state::Selection};
#[cfg(feature = "search")]
use regex::Regex;
use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

const COLS: usize = 80;
const ROWS: usize = 40;
const WARMUP: u32 = 1;
const SAMPLES: u32 = 5;

const WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "mike", "november", "oscar", "papa",
];

struct BenchRow {
    name: &'static str,
    iters: u32,
    samples: u32,
    median: Duration,
    mean: Duration,
}

/// Run `op` on a fresh state per sample and report the median and mean
/// per-operation duration.
fn run_case<S>(
    name: &'static str,
    iters: u32,
    warmup: u32,
    samples: u32,
    mut setup: impl FnMut() -> S,
    mut op: impl FnMut(&mut S),
) -> BenchRow {
    for _ in 0..warmup {
        let mut state = setup();
        for _ in 0..iters {
            op(&mut state);
        }
    }

    let mut per_op = Vec::with_capacity(usize::try_from(samples).expect("sample count fits usize"));
    for _ in 0..samples {
        let mut state = setup();
        let start = Instant::now();
        for _ in 0..iters {
            op(&mut state);
        }
        per_op.push(start.elapsed() / iters);
    }

    per_op.sort_unstable();
    let median = per_op[per_op.len() / 2];
    let mean = per_op.iter().copied().sum::<Duration>() / samples;
    BenchRow {
        name,
        iters,
        samples,
        median,
        mean,
    }
}

fn format_duration(duration: Duration) -> String {
    let micros = duration.as_secs_f64() * 1_000_000.0;
    if micros >= 1_000.0 {
        let millis = micros / 1_000.0;
        format!("{millis:.3} ms")
    } else {
        format!("{micros:.2} µs")
    }
}

fn print_table(rows: &[BenchRow]) {
    let name_width = rows
        .iter()
        .map(|row| row.name.len())
        .max()
        .unwrap_or(0)
        .max("benchmark".len());

    println!();
    println!("minus benchmark results");
    println!();
    println!(
        "{:<name_width$} {:>12} {:>8} {:>14} {:>14}",
        "benchmark", "iters/sample", "samples", "median", "mean"
    );
    println!("{}", "-".repeat(name_width + 54));
    for row in rows {
        let name = row.name;
        let iters = row.iters;
        let samples = row.samples;
        let median = format_duration(row.median);
        let mean = format_duration(row.mean);
        println!("{name:<name_width$} {iters:>12} {samples:>8} {median:>14} {mean:>14}");
    }
    println!();
}

fn next_seed(seed: &mut u64) {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
}

fn fill_words(line: &mut String, target: usize, seed: &mut u64) {
    let word_count = u64::try_from(WORDS.len()).expect("word count fits u64");
    while line.len() < target {
        next_seed(seed);
        let index = usize::try_from(*seed % word_count).expect("index fits usize");
        line.push_str(WORDS[index]);
        line.push(' ');
    }
}

/// Plain ASCII lines whose byte lengths vary over `40..=140`.
fn plain_text(count: usize) -> String {
    let mut text = String::with_capacity(count * 144);
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    for idx in 0..count {
        next_seed(&mut seed);
        let target = 40 + usize::try_from(seed % 101).expect("modulo fits usize");
        let mut line = String::with_capacity(target + 8);
        write!(line, "line {idx:06} ").expect("write to string");
        fill_words(&mut line, target, &mut seed);
        line.truncate(target);
        line.push('\n');
        text.push_str(&line);
    }
    text
}

/// Lines where every fifth one contains `target_word`, either as plain text or
/// wrapped in multiple CSI color sequences.
fn search_text(count: usize, ansi: bool) -> String {
    let mut text = String::with_capacity(count * if ansi { 160 } else { 120 });
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for idx in 0..count {
        let mut body = String::with_capacity(80);
        fill_words(&mut body, 60, &mut seed);
        let hit = idx % 5 == 0;
        if ansi {
            let word = if hit { "target_word" } else { "plain_text" };
            writeln!(
                text,
                "\x1b[32m{idx:05}\x1b[0m \x1b[1;34m{word}\x1b[0m {body}\x1b[33m tail\x1b[0m"
            )
            .expect("write to string");
        } else if hit {
            writeln!(text, "line {idx:06} target_word {body}").expect("write to string");
        } else {
            writeln!(text, "line {idx:06} {body}").expect("write to string");
        }
    }
    text
}

/// Short ANSI-styled lines that stay on one formatted row even with line
/// numbers enabled.
fn ansi_short_text(count: usize) -> String {
    let mut text = String::with_capacity(count * 64);
    for idx in 0..count {
        writeln!(
            text,
            "\x1b[32m{idx:05}\x1b[0m \x1b[1;34mvalue\x1b[0m \x1b[33mtail\x1b[0m"
        )
        .expect("write to string");
    }
    text
}

/// Wide ANSI-styled lines with double-width Unicode, long enough to keep
/// scrolling to `left_mark` 40 meaningful.
fn wide_text(count: usize) -> String {
    const FRAGMENT: &str = "日本語テキストとUnicodeのサンプル行です αβγδεζηθικλμ";
    let mut text = String::with_capacity(count * 256);
    for idx in 0..count {
        writeln!(
            text,
            "\x1b[36m{idx:05}\x1b[0m {FRAGMENT} {FRAGMENT} {FRAGMENT}"
        )
        .expect("write to string");
    }
    text
}

fn new_state(line_wrapping: bool, line_numbers: LineNumbers) -> PagerState {
    let mut ps = PagerState::new().expect("failed to create pager state");
    ps.cols = COLS;
    ps.rows = ROWS;
    ps.line_numbers = line_numbers;
    ps.screen.line_wrapping = line_wrapping;
    ps
}

fn state_with_text(text: &str, line_wrapping: bool, line_numbers: LineNumbers) -> PagerState {
    let mut ps = new_state(line_wrapping, line_numbers);
    ps.screen.set_orig_text(text.to_string());
    ps.reformat_display();
    ps
}

#[cfg(feature = "search")]
#[allow(clippy::trivial_regex)]
fn search_state(text: &str) -> PagerState {
    let mut ps = state_with_text(text, true, LineNumbers::Enabled);
    ps.search_state.search_term = Some(Regex::new("target_word").expect("valid regex"));
    ps.reformat_display();
    ps
}

#[cfg(feature = "image")]
fn image_document(line_count: usize, image_count: usize) -> (String, Vec<std::ops::Range<usize>>) {
    let spacing = line_count / (image_count + 1);
    let mut text = String::with_capacity(line_count * 64);
    let mut ranges = Vec::with_capacity(image_count);
    for idx in 0..line_count {
        if ranges.len() < image_count && (idx + 1) % spacing == 0 {
            let start = text.len();
            write!(text, "[[image {}]]", ranges.len()).expect("write to string");
            ranges.push(start..text.len());
            text.push('\n');
        } else {
            writeln!(text, "row {idx:05} plain benchmark text for image clipping")
                .expect("write to string");
        }
    }
    (text, ranges)
}

#[cfg(feature = "image")]
fn sample_image() -> DynamicImage {
    let mut image = DynamicImage::new_rgba8(60, 60);
    if let Some(rgba) = image.as_mut_rgba8() {
        for (idx, pixel) in rgba.pixels_mut().enumerate() {
            let value = u8::try_from(idx % 256).expect("modulo 256 fits u8");
            pixel.0 = [value, 255 - value, value / 2, 255];
        }
    }
    image
}

#[cfg(feature = "image")]
fn image_state(
    text: &str,
    ranges: &[std::ops::Range<usize>],
    protocol: ImageProtocol,
) -> PagerState {
    let mut ps = new_state(false, LineNumbers::Disabled);
    ps.screen.image_protocol = protocol;
    ps.screen.cell_size = (10, 20);
    ps.screen.set_orig_text(text.to_string());
    let image = sample_image();
    for range in ranges {
        ps.screen.image_replacements.push(ImageReplacement::new(
            range.clone(),
            Image::new(image.clone()),
        ));
    }
    ps.screen
        .image_replacements
        .sort_by_key(|replacement| replacement.range.start);
    ps.reformat_display();
    assert!(
        !ps.screen.image_spans.is_empty(),
        "benchmark image replacements produced no spans"
    );
    ps
}

#[test]
#[ignore = "manual benchmark suite"]
#[allow(clippy::too_many_lines)]
fn run_benchmarks() {
    let mut rows = Vec::new();

    let plain = plain_text(20_000);
    rows.push(run_case(
        "reformat_wrapped_with_line_numbers",
        1,
        WARMUP,
        SAMPLES,
        || state_with_text(&plain, true, LineNumbers::Enabled),
        |ps| {
            ps.reformat_display();
            black_box(ps.screen.formatted_lines_count());
        },
    ));
    rows.push(run_case(
        "reformat_unwrapped_no_line_numbers",
        1,
        WARMUP,
        SAMPLES,
        || state_with_text(&plain, false, LineNumbers::Disabled),
        |ps| {
            ps.reformat_display();
            black_box(ps.screen.formatted_lines_count());
        },
    ));

    let append_lines: Vec<String> = plain_text(5_000)
        .lines()
        .map(|line| format!("{line}\n"))
        .collect();
    rows.push(run_case(
        "append_str_clean_lines",
        1,
        WARMUP,
        SAMPLES,
        || new_state(true, LineNumbers::Enabled),
        |ps| {
            for line in &append_lines {
                ps.append_str(line);
            }
            black_box(ps.screen.formatted_lines_count());
        },
    ));

    let initial = plain_text(10_000);
    let chunks: Vec<String> = (0..1_000_u32)
        .map(|idx| {
            if idx % 10 == 9 {
                String::from(" token_chunk\n")
            } else {
                String::from(" token_chunk")
            }
        })
        .collect();
    rows.push(run_case(
        "append_str_unterminated_chunks",
        1,
        WARMUP,
        SAMPLES,
        || state_with_text(&initial, true, LineNumbers::Enabled),
        |ps| {
            for chunk in &chunks {
                ps.append_str(chunk);
            }
            black_box(ps.screen.formatted_lines_count());
        },
    ));

    #[cfg(feature = "search")]
    {
        let plain_search = search_text(15_000, false);
        rows.push(run_case(
            "search_reformat_plain_text",
            1,
            WARMUP,
            SAMPLES,
            || search_state(&plain_search),
            |ps| {
                ps.reformat_display();
                black_box(ps.search_state.search_idx.len());
            },
        ));

        let ansi_search = search_text(15_000, true);
        rows.push(run_case(
            "search_reformat_ansi_text",
            1,
            WARMUP,
            SAMPLES,
            || search_state(&ansi_search),
            |ps| {
                ps.reformat_display();
                black_box(ps.search_state.search_idx.len());
            },
        ));
    }

    let wide = wide_text(5_000);
    rows.push(run_case(
        "horizontal_scroll_render_rows",
        1,
        WARMUP,
        SAMPLES,
        || state_with_text(&wide, false, LineNumbers::Enabled),
        |ps| {
            for left_mark in 0..40 {
                ps.left_mark = left_mark;
                black_box(ps.render_rows_for_display(0, 60));
            }
        },
    ));

    let ansi_doc = ansi_short_text(50_000);
    rows.push(run_case(
        "extract_selection_large_doc",
        1,
        WARMUP,
        SAMPLES,
        || {
            let mut ps = state_with_text(&ansi_doc, true, LineNumbers::Enabled);
            ps.selection_anchor = Some(Selection {
                absolute_row: 25_000,
                col: 0,
            });
            ps.selection = Some(Selection {
                absolute_row: 25_025,
                col: 10,
            });
            ps
        },
        |ps| {
            black_box(ps.extract_selection());
        },
    ));

    let ansi_selection = ansi_short_text(1_000);
    rows.push(run_case(
        "selection_render_rows",
        1,
        WARMUP,
        SAMPLES,
        || {
            let mut ps = state_with_text(&ansi_selection, true, LineNumbers::Enabled);
            ps.selection_anchor = Some(Selection {
                absolute_row: 100,
                col: 0,
            });
            ps.selection = Some(Selection {
                absolute_row: 140,
                col: 30,
            });
            ps
        },
        |ps| {
            black_box(ps.render_rows_for_display(95, 145));
        },
    ));

    #[cfg(feature = "search")]
    {
        rows.push(run_case(
            "format_prompt_active",
            10_000,
            WARMUP,
            SAMPLES,
            || {
                let mut ps = new_state(true, LineNumbers::Enabled);
                ps.search_state.search_idx = (0..500_usize).map(|idx| idx * 3).collect();
                ps.prefix_num = String::from("123");
                ps.follow_output = true;
                ps
            },
            |ps| {
                ps.format_prompt();
                black_box(ps.displayed_prompt.len());
            },
        ));
    }

    #[cfg(feature = "image")]
    {
        // The graphics protocol is configured per screen, so the half-block and
        // sixel variants run as separate cases over the same eight replacements.
        let (image_doc, image_ranges) = image_document(2_000, 8);
        let protocols = [
            (
                "image_reformat_and_clip_halfblocks",
                ImageProtocol::Halfblocks,
            ),
            ("image_reformat_and_clip_sixel", ImageProtocol::Sixel),
        ];
        for (name, protocol) in protocols {
            rows.push(run_case(
                name,
                1,
                WARMUP,
                SAMPLES,
                || image_state(&image_doc, &image_ranges, protocol),
                |ps| {
                    ps.reformat_display();
                    for span in &ps.screen.image_spans {
                        black_box(ps.render_rows_for_display(span.start_row, span.end_row));
                        black_box(ps.render_rows_for_display(
                            (span.start_row + 1).min(span.end_row),
                            span.end_row,
                        ));
                    }
                },
            ));
        }
    }

    print_table(&rows);
}
