# Use rule packs

Notar checks an invoice with the [embedded packs](../reference/rule-sets.md#embedded-packs). Rule
packs from files add Peppol BIS Billing 3.0 and the earlier releases of XRechnung and
Factur-X / ZUGFeRD.

## Build the pack files

Pack files are built once from the published rules, on your machine. You need Python 3 and a
fetched corpus; [CONTRIBUTING.md](../../CONTRIBUTING.md#corpus) shows how to fill it.

```bash
export NOTAR_CORPUS=/path/to/corpus
python3 tools/packs/build.py --load-only
```

This writes one `.pack` file per pack to `$NOTAR_CORPUS/packs`, for example
`peppol-bis3-3.1.0.pack`, and prints each file's SHA-256 in the form `sha256sum -c` reads. Name
another directory with `--load-only DIR`; it lies outside the repository. Two builds from the same
sources give the same bytes, and `build.py --check FILE...` compares pack files with a rebuild.

## Check with a pack

Name the file with `--pack`; repeat the option to load several:

```bash
notar check --pack "$NOTAR_CORPUS/packs/peppol-bis3-3.1.0.pack" invoice.xml
```

The report names the pack that judged the invoice:

```json
{
  "schema_version": "1.1",
  "verdict": "valid",
  "stage": "rules",
  "scenario": "Peppol BIS Billing 3.0 UBL Invoice",
  "pack": {
    "name": "peppol-bis3-3.1.0",
    "version": "3.1.0"
  },
  "findings": []
}
```

A file that is no pack, or a pack whose files fail their checksums or use a construct Notar does
not run, ends the run with exit code 2 and a message that starts `notar: --pack`.

## Rules of the day

A rule pack applies on the days of its validity period, and several versions of one family can be
loaded together. The version whose period covers the invoice's issue date judges the invoice:
`cbc:IssueDate` in UBL, the issue date in format 102 in CII. Without a readable issue date the
newest version judges it. The system clock plays no part.

A document dated before the first version of a family is judged by that first version, without a
warning. It is not reported as `PACK-EXPIRED`: only a document dated after the end of the version
that judges it is.

Give another day with `--as-of`:

```bash
notar check --as-of 2027-03-01 \
  --pack "$NOTAR_CORPUS/packs/peppol-bis3-3.0.22.pack" \
  --pack "$NOTAR_CORPUS/packs/peppol-bis3-3.1.0.pack" invoice.xml
```

When the version that judges has ended and no later one is loaded, the report's first finding is a
warning, which makes a `valid` verdict `valid_with_warnings`:

```json
{
  "rule": "PACK-EXPIRED",
  "severity": "warning",
  "location": "",
  "text": "The rule pack peppol-bis3-3.0.22 applies until 2027-02-21; no version of its family applies on 2027-03-01.",
  "message": "The rule pack peppol-bis3-3.0.22 applies until 2027-02-21; no version of its family applies on 2027-03-01."
}
```

Two versions of a family whose periods share a day are refused with exit code 2.

## Check a signature from Rust

A pack file can come with a detached signature made by `cosign sign-blob --key`. The library checks
it offline against the public keys you trust. The command does not check signatures.

```rust
use notar::{RulePack, TrustedKeys, Validator};

let keys = TrustedKeys::from_pem(&[&std::fs::read_to_string("cosign.pub")?])?;
let bytes = std::fs::read("peppol-bis3-3.1.0.pack")?;
let signature = std::fs::read("peppol-bis3-3.1.0.pack.sig")?;
let pack = RulePack::from_signed_pack_file(&bytes, Some(&signature), &keys)?;
let validator = Validator::embedded_with(vec![pack])?;
```

An unsigned, altered or wrong-key pack is refused as untrusted. To sign pack files with a cosign
key pair, run `python3 tools/packs/sign.py --key cosign.key FILE...`; each `FILE.sig` holds the
signature on one line. See [Pack files](../reference/pack-files.md#signatures) for the key and
signature formats.
