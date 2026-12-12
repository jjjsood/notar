//! Times parsing and validation: `cargo bench` takes the numbers, `cargo test` runs each once.
//! Typical invoices, from the XRechnung test suite: `01.18a-INVOICE_uncefact.xml` (CII) and
//! `01.12a-INVOICE_ubl.xml` (UBL). Largest invoice: the CEN UBL example `FT G2G_TD01 con
//! Allegato, Bonifico e Split Payment.xml`. Reference machine: AMD Ryzen 9 7950X, 16 cores,
//! 32 threads, 60 GiB, Linux; its numbers are in `benches/baseline.txt`.

#[path = "../../notar-conformance/tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::time::Instant;

use common::{
    corpus_root, entry, fixed_clock, manifest_entries, member, pinned_members, sha256_hex,
};
use notar::{Options, Report, Validator};

const SUITE: &str = "xrechnung-testsuite-2026-08-31";
const TYPICAL: [(&str, &str); 2] = [
    ("cii", "instances/standard/01.18a-INVOICE_uncefact.xml"),
    ("ubl", "instances/standard/01.12a-INVOICE_ubl.xml"),
];
const LARGEST: &str = "cen-testfiles-1.3.17/ubl/examples/\
                       FT G2G_TD01 con Allegato, Bonifico e Split Payment.xml";
// Outside the tree the corpus manifest pins, so pinned here.
const LARGEST_SHA256: &str = "b789ae1942994ac2cf4aba8387023c36e815906e2938fafaabd2e052eede6806";

const PARSE_ITERATIONS: usize = 50;
const WARM_ITERATIONS: usize = 200;
const COLD_ITERATIONS: usize = 20;

fn main() {
    let Some(root) = corpus_root() else { return };
    // `cargo bench` passes `--bench`, `cargo test` does not.
    let bench = std::env::args().any(|arg| arg == "--bench");

    let suite = pinned_members(&root, entry(&manifest_entries(), SUITE));
    let path = root.join(LARGEST);
    let largest = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let hash = sha256_hex(&largest);
    assert!(
        hash == LARGEST_SHA256,
        "{}: SHA-256 {hash} differs from the pin {LARGEST_SHA256}",
        path.display()
    );

    // The embedded packs read the date; a fixed one keeps every report equal.
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    let embedded = || Validator::embedded().expect("the embedded packs load");

    println!("measurement\tinput\titerations\tmedian_us\tp25_us\tp75_us");
    measure(
        bench,
        "parse",
        LARGEST,
        PARSE_ITERATIONS,
        || notar_xml::parse(black_box(&largest), &notar_xml::Options::default()),
        |document| assert!(document.is_ok(), "{LARGEST}: {:?}", document.as_ref().err()),
    );

    let validator = embedded();
    for (syntax, name) in TYPICAL {
        let bytes = member(&suite, name);
        let validate = |validator: &Validator| {
            let report = validator.validate(black_box(bytes), &options);
            report.unwrap_or_else(|e| panic!("{name}: {e}"))
        };
        // Warm and cold alike give the first report of the invoice.
        let mut first = None;
        let mut check = |report: &Report| {
            assert!(report.scenario.is_some(), "{name}: no scenario matches");
            let first = first.get_or_insert_with(|| report.clone());
            assert_eq!(report, first, "{name}: the reports differ");
        };
        measure(
            bench,
            &format!("warm-{syntax}"),
            name,
            WARM_ITERATIONS,
            || validate(&validator),
            &mut check,
        );
        measure(
            bench,
            &format!("cold-{syntax}"),
            name,
            COLD_ITERATIONS,
            // The validator is returned so that dropping it is not timed.
            || {
                let fresh = embedded();
                let report = validate(&fresh);
                (fresh, report)
            },
            |(_, report)| check(report),
        );
    }
}

/// Times `run` and prints the row of one measurement; `check` and the drop of each result are
/// not timed. With `bench`, 3 warm-ups precede `iterations` timed runs, else one run is timed.
fn measure<T>(
    bench: bool,
    measurement: &str,
    input: &str,
    iterations: usize,
    run: impl Fn() -> T,
    mut check: impl FnMut(&T),
) {
    let (warm_ups, iterations) = if bench { (3, iterations) } else { (0, 1) };
    let mut times = Vec::with_capacity(iterations);
    for i in 0..warm_ups + iterations {
        let start = Instant::now();
        let result = black_box(run());
        let time = start.elapsed();
        check(&result);
        if i >= warm_ups {
            times.push(time);
        }
    }
    times.sort_unstable();
    let quartile = |q: usize| times[(times.len() - 1) * q / 4].as_micros();
    // Tabs, because the input names hold spaces.
    println!(
        "{measurement}\t{input}\t{iterations}\t{}\t{}\t{}",
        quartile(2),
        quartile(1),
        quartile(3)
    );
}
