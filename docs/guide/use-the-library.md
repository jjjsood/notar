# Validate from Rust

The `notar` crate is not published; depend on it by path from a checkout of the repository:

```toml
[dependencies]
notar = { path = "../Notar/crates/notar" }
```

The crate needs Rust 1.94 or newer.

```rust
use std::time::{SystemTime, UNIX_EPOCH};

use notar::{Options, Validator, Verdict};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let validator = Validator::embedded()?;

    let mut options = Options::default();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    options.set_clock(i64::try_from(now.as_secs())?);

    let bytes = std::fs::read("invoice.xml")?;
    let report = validator.validate(&bytes, &options)?;

    if report.verdict == Verdict::Invalid {
        for finding in &report.findings {
            println!("{:?} {:?}: {}", finding.severity, finding.rule, finding.text);
        }
    }
    println!("{}", report.to_json());
    Ok(())
}
```

- Load a `Validator` once and share it between threads.
- `Validator::embedded()` holds the built-in packs. `Validator::embedded_with(packs)` adds packs
  loaded from files (see [Use rule packs](use-rule-packs.md)); `RulePack::from_pack_file(&bytes)`
  loads one.
- `Options::as_of` sets the day whose rules apply; `None` takes the invoice's issue date. The
  report's `pack` names the pack that judged the invoice.
- The library does no I/O and does not read the clock. The built-in rules use the current date, so
  set it with `Options::set_clock`.
- An invalid invoice, or input that is not XML, is a `Report`. `Err` means there is no report: an
  exceeded [limit](../reference/command-line.md#limits), a missing date or a defective rule pack.
- The features `rules-en16931`, `rules-xrechnung` and `rules-facturx` embed the built-in packs;
  `rules-loader` enables loading packs and checking their signatures. All are on by default.
  `rules-peppol` embeds nothing, as Peppol packs are loaded.
- XML Schema validation is the default feature `xsd`. With `default-features = false` only the
  business rules run, and each report with a scenario starts with an `XSD-SKIPPED` warning.
- `Report::svrl` is empty when the schema check fails; the findings are in `Report::findings`.
- `Report::svrl_output` gives the [SVRL](../reference/command-line.md#svrl-output).
