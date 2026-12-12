#[path = "../../notar-conformance/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use common::{
    corpus_documents, corpus_root, entry, field, fixed_clock, manifest_entries, manifest_sha256,
    member, pinned_members, sha256_hex,
};
use notar_conformance::{Outcome, Reference, SaxonResult, canonical_svrl, read_reference};
use notar_rules::{
    Cause, Date, Embedded, Error, Language, Manifest, Messages, Origin, Pack, Scenario,
    ScenarioSet, Template, embedded,
};
#[cfg(feature = "loader")]
use notar_rules::{TrustedKeys, Untrusted};
use notar_xml::{Document, NodeKind, Position};
use notar_xslt::RunOptions;

const FACTURX: &str = "facturx-1.09.2";
/// Per Factur-X profile with a stylesheet of FeRD: its directory below `Schema/` and the name of
/// that stylesheet.
const PROFILES: [(&str, &str); 5] = [
    ("0_Factur-X_1.09.2_MINIMUM", "MINIMUM"),
    ("1_Factur-X_1.09.2_BASICWL", "BASIC-WL"),
    ("2_Factur-X_1.09.2_BASIC", "BASIC"),
    ("3_Factur-X_1.09.2_EN16931", "EN16931"),
    ("4_Factur-X_1.09.2_EXTENDED", "EXTENDED"),
];
/// Per Factur-X scenario, in the order of the sample directories: its profile, the directory of
/// its schema, the guideline identifiers it admits and the KoSIT stylesheets it runs after FeRD's.
const FACTURX_SCENARIOS: [(&str, &str, &[&str], &[&str]); 6] = [
    (
        "MINIMUM",
        "0_Factur-X_1.09.2_MINIMUM",
        &["urn:factur-x.eu:1p0:minimum", "urn:zugferd.de:2p0:minimum"],
        &[],
    ),
    (
        "BASIC-WL",
        "1_Factur-X_1.09.2_BASICWL",
        &["urn:factur-x.eu:1p0:basicwl", "urn:zugferd.de:2p0:basicwl"],
        &[],
    ),
    (
        "BASIC",
        "2_Factur-X_1.09.2_BASIC",
        &[
            "urn:cen.eu:en16931:2017#compliant#urn:factur-x.eu:1p0:basic",
            "urn:cen.eu:en16931:2017#compliant#urn:zugferd.de:2p0:basic",
        ],
        &[],
    ),
    (
        "EN16931",
        "3_Factur-X_1.09.2_EN16931",
        &["urn:cen.eu:en16931:2017"],
        &[],
    ),
    (
        "EXTENDED",
        "4_Factur-X_1.09.2_EXTENDED",
        &[
            "urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended",
            "urn:cen.eu:en16931:2017#conformant#urn:zugferd.de:2p0:extended",
        ],
        &[],
    ),
    (
        "XRECHNUNG",
        "3_Factur-X_1.09.2_EN16931",
        &["urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0"],
        &[CEN_CII, XRECHNUNG_CII],
    ),
];
const XRECHNUNG: &str = "xrechnung-3.0.2+kosit-2026-08-31";
const EN16931: &str = "en16931-1.3.16+kosit-2026-08-31";
const CEN_CII: &str = "resources/cii/16b/xsl/EN16931-CII-validation.xsl";
const CEN_UBL: &str = "resources/ubl/2.1/xsl/EN16931-UBL-validation.xsl";
const XRECHNUNG_CII: &str = "resources/xrechnung/3.0.2/xsl/XRechnung-CII-validation.xsl";
const CII_ROOT: &str = "resources/cii/16b/xsd/CrossIndustryInvoice_100pD16B.xsd";

/// The schemas the scenarios of both KoSIT packs reach.
const SCHEMAS: [&str; 19] = [
    "resources/cii/16b/xsd/CrossIndustryInvoice_100pD16B.xsd",
    "resources/cii/16b/xsd/CrossIndustryInvoice_QualifiedDataType_100pD16B.xsd",
    "resources/cii/16b/xsd/CrossIndustryInvoice_ReusableAggregateBusinessInformationEntity_100pD16B.xsd",
    "resources/cii/16b/xsd/CrossIndustryInvoice_UnqualifiedDataType_100pD16B.xsd",
    "resources/ubl/2.1/xsd/common/CCTS_CCT_SchemaModule-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-CommonAggregateComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-CommonBasicComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-CommonExtensionComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-CommonSignatureComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-ExtensionContentDataType-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-QualifiedDataTypes-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-SignatureAggregateComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-SignatureBasicComponents-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-UnqualifiedDataTypes-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-XAdESv132-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-XAdESv141-2.1.xsd",
    "resources/ubl/2.1/xsd/common/UBL-xmldsig-core-schema-2.1.xsd",
    "resources/ubl/2.1/xsd/maindoc/UBL-CreditNote-2.1.xsd",
    "resources/ubl/2.1/xsd/maindoc/UBL-Invoice-2.1.xsd",
];

fn pack_named(name: &str) -> &'static Embedded {
    let found = embedded().iter().find(|pack| pack.name == name);
    found.unwrap_or_else(|| panic!("no embedded pack {name}"))
}

fn content(pack: &Embedded, path: &str) -> &'static [u8] {
    let found = pack.files.iter().find(|(p, _)| *p == path);
    found
        .unwrap_or_else(|| panic!("{}: no {path}", pack.name))
        .1
}

/// Caps on the distinct uncompressed bytes of the embedded packs, each the measured size plus
/// about half: the EN 16931 and XRechnung packs together (3,297,370 B), the Factur-X pack with
/// the files it shares with them (5,362,108 B), and every embedded pack (7,489,143 B).
const KOSIT_BUDGET: usize = 4_950_000;
const FACTURX_BUDGET: usize = 8_050_000;
const TOTAL_BUDGET: usize = 11_250_000;

/// Per cap, its group, the distinct file contents of `packs` that count against it and the cap:
/// the bytes of the packs named `en16931-` or `xrechnung-`, those of the packs named `facturx-`,
/// and all of them. Identical content counts once within a cap.
fn budget_totals(packs: &[Embedded]) -> [(&'static str, usize, usize); 3] {
    let distinct = |keep: &dyn Fn(&str) -> bool| -> usize {
        let contents: BTreeSet<&[u8]> = packs
            .iter()
            .filter(|pack| keep(pack.name))
            .flat_map(|pack| pack.files.iter().map(|(_, content)| *content))
            .collect();
        contents.iter().map(|content| content.len()).sum()
    };
    let kosit = |name: &str| name.starts_with("en16931-") || name.starts_with("xrechnung-");
    [
        ("EN 16931 and XRechnung", distinct(&kosit), KOSIT_BUDGET),
        (
            "Factur-X",
            distinct(&|name| name.starts_with("facturx-")),
            FACTURX_BUDGET,
        ),
        ("all embedded packs", distinct(&|_| true), TOTAL_BUDGET),
    ]
}

/// One message per cap that the distinct file contents of `packs` exceed.
fn budget_overruns(packs: &[Embedded]) -> Vec<String> {
    budget_totals(packs)
        .into_iter()
        .filter(|(_, bytes, cap)| bytes > cap)
        .map(|(group, bytes, cap)| format!("{group}: {bytes} distinct bytes, the budget is {cap}"))
        .collect()
}

/// A pack named `name` holding one file of `content`.
fn pack_of(name: &'static str, content: Vec<u8>) -> Embedded {
    let content: &'static [u8] = Box::leak(content.into_boxed_slice());
    let files: &'static [(&str, &[u8])] = Box::leak(Box::new([("file", content)]));
    Embedded { name, files }
}

#[test]
fn embedded_size_budget() {
    for (group, bytes, cap) in budget_totals(embedded()) {
        println!("{group}: {bytes} distinct bytes of {cap}");
    }
    let overruns = budget_overruns(embedded());
    assert!(overruns.is_empty(), "{overruns:#?}");

    let over = pack_of("facturx-fixture", vec![0; FACTURX_BUDGET + 1]);
    let overruns = budget_overruns(&[over]);
    assert_eq!(
        overruns,
        [format!(
            "Factur-X: {} distinct bytes, the budget is {FACTURX_BUDGET}",
            FACTURX_BUDGET + 1
        )]
    );

    let size = KOSIT_BUDGET / 2 + 1;
    let twice = [
        pack_of("en16931-fixture", vec![1; size]),
        pack_of("xrechnung-fixture", vec![1; size]),
    ];
    assert!(budget_overruns(&twice).is_empty());
    let different = [
        pack_of("en16931-fixture", vec![1; size]),
        pack_of("xrechnung-fixture", vec![2; size]),
    ];
    let [only] = &budget_overruns(&different)[..] else {
        panic!("one cap exceeded")
    };
    assert!(only.starts_with("EN 16931 and XRechnung: "), "{only}");
}

#[test]
fn embedded_manifest_describes_every_embedded_pack() {
    let names: Vec<&str> = embedded().iter().map(|pack| pack.name).collect();
    assert_eq!(names, [EN16931, XRECHNUNG, FACTURX]);
    for (name, origin) in [(EN16931, Origin::Notar), (XRECHNUNG, Origin::Published)] {
        let files = pack_named(name).files;
        let pack = Pack::load(files).unwrap_or_else(|e| panic!("{name}: {e}"));
        let manifest = pack.manifest();
        assert_eq!(manifest.name, name);
        assert_eq!(manifest.version, "2026-08-31");
        assert_eq!(manifest.family, name.split('-').next().unwrap());
        assert_eq!(
            manifest.source_url,
            "https://github.com/itplr-kosit/validator-configuration-xrechnung/releases/download/v2026-08-31/xrechnung-3.0.2-validator-configuration-2026-08-31.zip"
        );
        assert_eq!(
            manifest.source_sha256,
            "2530cd107c414511c5d0462ec10f886910395abfca820db82e83d70bf01221a8"
        );
        assert_eq!(manifest.valid_from, day("2026-08-31"));
        assert_eq!(manifest.valid_until, None);
        assert_eq!(
            manifest.licence,
            "Apache-2.0 AND EUPL-1.2 AND W3C-19980720 AND LicenseRef-OASIS-Notices \
             AND LicenseRef-UNCEFACT AND LicenseRef-ETSI-XAdES"
        );
        let texts: Vec<(&str, &str)> = manifest
            .licence_texts
            .iter()
            .map(|(spdx, file)| (spdx.as_str(), file.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                ("Apache-2.0", "LICENSES/Apache-2.0.txt"),
                ("EUPL-1.2", "LICENSES/EUPL-1.2.txt"),
                ("W3C-19980720", "LICENSES/W3C-19980720.html"),
                ("LicenseRef-OASIS-Notices", "LICENSES/OASIS-Notices.txt"),
                ("LicenseRef-UNCEFACT", CII_ROOT),
                ("LicenseRef-ETSI-XAdES", "NOTICE"),
            ]
        );
        assert_eq!(manifest.notices, ["LICENSES/KoSIT-NOTICE", "NOTICE"]);
        for path in texts.iter().map(|t| t.1).chain(["NOTICE"]) {
            assert!(!content(pack_named(name), path).is_empty(), "{path}");
        }
        assert_eq!(manifest.scenario_file, "scenarios.xml");
        assert_eq!(manifest.scenario_origin, origin);
        assert_eq!(manifest.messages_file.as_deref(), Some("messages.xml"));
        assert_eq!(manifest.german_file, None);
        let written = String::from_utf8_lossy(content(pack_named(name), "manifest.xml"));
        assert!(written.contains("<precompiled/>"));
        assert_lists_every_file(files, manifest);
        let mut schemas: Vec<&str> = files
            .iter()
            .map(|&(path, _)| path)
            .filter(|path| path.ends_with(".xsd"))
            .collect();
        schemas.sort();
        assert_eq!(schemas, SCHEMAS, "{name}");
    }
}

/// The manifest lists each of `files` but itself, with the checksum of its bytes.
fn assert_lists_every_file(files: &[(&str, &[u8])], manifest: &Manifest) {
    let listed: Vec<(&str, String)> = manifest
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.sha256.clone()))
        .collect();
    let mut held: Vec<(&str, String)> = files
        .iter()
        .filter(|(path, _)| *path != "manifest.xml")
        .map(|&(path, bytes)| (path, sha256_hex(bytes)))
        .collect();
    held.sort();
    assert_eq!(listed, held, "{}", manifest.name);
}

/// Per earlier XRechnung pack, as `--load-only` writes it below the corpus: its name, family, the
/// pin of the KoSIT configuration it is made from, the CEN release that configuration bundles,
/// and the first and last day of its validity.
#[cfg(feature = "loader")]
const EARLIER: [(&str, &str, &str, &str, &str, &str); 6] = [
    (
        "xrechnung-2.3.1+kosit-2023-05-12",
        "xrechnung-2.3",
        "xrechnung-config-2023-05-12",
        "1.3.9",
        "2023-08-01",
        "2024-01-31",
    ),
    (
        "en16931-1.3.9+kosit-2023-05-12",
        "en16931",
        "xrechnung-config-2023-05-12",
        "1.3.9",
        "2023-08-01",
        "2024-01-31",
    ),
    (
        "xrechnung-2.2.0+kosit-2022-11-15",
        "xrechnung-2.2",
        "xrechnung-config-2022-11-15",
        "1.3.7",
        "2022-11-15",
        "2023-07-31",
    ),
    (
        "en16931-1.3.7+kosit-2022-11-15",
        "en16931",
        "xrechnung-config-2022-11-15",
        "1.3.7",
        "2022-11-15",
        "2023-07-31",
    ),
    (
        "xrechnung-2.1.1+kosit-2021-11-15",
        "xrechnung-2.1",
        "xrechnung-config-2021-11-15",
        "1.3.6a",
        "2022-02-01",
        "2022-07-31",
    ),
    (
        "en16931-1.3.6a+kosit-2021-11-15",
        "en16931",
        "xrechnung-config-2021-11-15",
        "1.3.6a",
        "2022-02-01",
        "2022-07-31",
    ),
];

/// The entries of a pack file, in order; the layout is described in `tools/packs/build.py`.
#[cfg(feature = "loader")]
fn pack_file_entries(bytes: &[u8]) -> Vec<(&str, &[u8])> {
    let mut rest = bytes
        .strip_prefix(b"notar-pack 1\n")
        .expect("the magic line");
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let (length, tail) = rest.split_at(4);
        let length = u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
        let (path, tail) = tail.split_at(length);
        let (length, tail) = tail.split_at(8);
        let length = u64::from_be_bytes(length.try_into().expect("eight bytes")) as usize;
        let (content, tail) = tail.split_at(length);
        entries.push((std::str::from_utf8(path).expect("a UTF-8 path"), content));
        rest = tail;
    }
    entries
}

#[cfg(feature = "loader")]
#[test]
fn earlier_xrechnung_packs_load() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    for (name, family, configuration, cen, start, end) in EARLIER {
        let path = corpus.join("packs").join(format!("{name}.pack"));
        let bytes = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "{}: {error}; write it with `python3 tools/packs/build.py --load-only`",
                path.display()
            )
        });
        let pack = Pack::from_pack_file(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let manifest = pack.manifest();
        let source = entry(&entries, configuration);
        assert_eq!(manifest.name, name);
        assert_eq!(manifest.version, field(source, "version"), "{name}");
        assert_eq!(manifest.family, family, "{name}");
        assert_eq!(manifest.source_url, field(source, "url"), "{name}");
        assert_eq!(manifest.source_sha256, field(source, "sha256"), "{name}");
        assert_eq!(manifest.valid_from, day(start), "{name}");
        assert_eq!(manifest.valid_until, Some(day(end)), "{name}");
        let published = name.starts_with("xrechnung-");
        let origin = if published {
            Origin::Published
        } else {
            Origin::Notar
        };
        assert_eq!(manifest.scenario_origin, origin, "{name}");

        // Every file Notar did not write is the archive's own, byte for byte.
        let held = pack_file_entries(&bytes);
        assert_lists_every_file(&held, manifest);
        let archive = pinned_members(&corpus, source);
        let mut written = Vec::new();
        for &(path, content) in &held {
            match archive.get(path) {
                // The EN 16931 pack keeps only the archive's EN 16931 scenarios.
                Some(original) if path == "scenarios.xml" && !published => {
                    assert_ne!(content, original.as_slice(), "{name}: {path}");
                }
                Some(original) => assert_eq!(content, original.as_slice(), "{name}: {path}"),
                None => written.push(path),
            }
        }
        written.sort_unstable();
        let expected = [
            "LICENSES/Apache-2.0.txt",
            "LICENSES/EUPL-1.2.txt",
            "LICENSES/KoSIT-NOTICE",
            "LICENSES/OASIS-Notices.txt",
            "LICENSES/W3C-19980720.html",
            "NOTICE",
            "business-terms.xml",
            "manifest.xml",
            "messages.xml",
        ];
        assert_eq!(written, expected, "{name}");
        let mut schemas: Vec<&str> = held
            .iter()
            .map(|&(path, _)| path)
            .filter(|path| path.ends_with(".xsd"))
            .collect();
        schemas.sort_unstable();
        assert_eq!(schemas, SCHEMAS, "{name}");

        // The notice names the configuration and the CEN release it bundles.
        let notice = held.iter().find(|(path, _)| *path == "NOTICE");
        let notice = String::from_utf8_lossy(notice.expect("a NOTICE").1);
        for part in [
            format!("XRechnung, release {}:", field(source, "version")),
            format!("Schematron of CEN, release {cen}:"),
            field(source, "url").to_owned(),
            field(source, "sha256").to_owned(),
        ] {
            assert!(notice.contains(&part), "{name}: NOTICE lacks {part:?}");
        }

        let scenarios = &pack.scenarios().scenarios;
        if published {
            let named = |s: &&Scenario| s.name.starts_with("EN16931 XRechnung");
            assert!(
                scenarios.iter().any(|s| named(&s)),
                "{name}: no XRechnung scenario"
            );
        } else {
            assert_eq!(scenarios.len(), 3, "{name}");
            assert!(
                scenarios.iter().all(|s| s.name.starts_with("EN16931 (")),
                "{name}"
            );
        }
    }
}

/// Per earlier Factur-X pack, as `--load-only` writes it below the corpus: its name, Factur-X
/// version, the pin of the Mustang checkout it is made from, the directory of that release's
/// schemas and stylesheets, the profiles that also run the CEN stylesheet, and the first and last
/// day of its validity.
#[cfg(feature = "loader")]
struct EarlierFacturx {
    name: &'static str,
    version: &'static str,
    pin: &'static str,
    directory: &'static str,
    cen: &'static [&'static str],
    start: &'static str,
    end: &'static str,
}

#[cfg(feature = "loader")]
const EARLIER_FACTURX: [EarlierFacturx; 3] = [
    EarlierFacturx {
        name: "facturx-1.07.3",
        version: "1.07.3",
        pin: "facturx-zugferd-2.3.3",
        directory: "ZF_233",
        cen: &[],
        start: "2024-09-18",
        end: "2026-01-14",
    },
    EarlierFacturx {
        name: "facturx-1.0.06",
        version: "1.0.06",
        pin: "facturx-zugferd-2.2",
        directory: "ZF_221",
        cen: &["BASIC", "EN16931"],
        start: "2022-03-01",
        end: "2024-09-17",
    },
    EarlierFacturx {
        name: "facturx-1.0.05",
        version: "1.0.05",
        pin: "facturx-zugferd-2.1.1",
        directory: "ZF_211",
        cen: &["EN16931"],
        start: "2020-03-24",
        end: "2022-02-28",
    },
];

#[cfg(feature = "loader")]
#[test]
fn earlier_facturx_packs_load() {
    const CEN: &str = "xslt/cii16931schematron/EN16931-CII-validation.xslt";
    const REPORT: &str = "resources/default-report.xsl";
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    let kosit = pinned_members(&corpus, entry(&entries, "xrechnung-config-2026-08-31"));
    for EarlierFacturx {
        name,
        version,
        pin,
        directory,
        cen,
        start,
        end,
    } in EARLIER_FACTURX
    {
        let path = corpus.join("packs").join(format!("{name}.pack"));
        let bytes = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "{}: {error}; write it with `python3 tools/packs/build.py --load-only`",
                path.display()
            )
        });
        let pack = Pack::from_pack_file(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let manifest = pack.manifest();
        let source = entry(&entries, pin);
        assert_eq!(manifest.name, name);
        assert_eq!(manifest.version, version, "{name}");
        assert_eq!(manifest.family, "facturx", "{name}");
        assert_eq!(manifest.source_url, field(source, "url"), "{name}");
        assert_eq!(manifest.source_sha256, field(source, "sha256"), "{name}");
        assert_eq!(manifest.valid_from, day(start), "{name}");
        assert_eq!(manifest.valid_until, Some(day(end)), "{name}");
        assert_eq!(manifest.scenario_origin, Origin::Notar, "{name}");

        // Every file Notar did not write is the pin's own, byte for byte, and the report
        // stylesheet is KoSIT's.
        let held = pack_file_entries(&bytes);
        assert_lists_every_file(&held, manifest);
        let checkout = pinned_members(&corpus, source);
        let mut written = Vec::new();
        for &(path, content) in &held {
            match checkout.get(path) {
                Some(original) => assert_eq!(content, original.as_slice(), "{name}: {path}"),
                None if path == REPORT => assert_eq!(content, kosit[REPORT].as_slice(), "{name}"),
                None => written.push(path),
            }
        }
        written.sort_unstable();
        let mut expected = vec![
            "LICENSES/Apache-2.0.txt",
            "LICENSES/FeRD-usage-rights.html",
            "LICENSES/KoSIT-NOTICE",
            "NOTICE",
            "business-terms.xml",
            "manifest.xml",
            "messages.xml",
            "scenarios.xml",
        ];
        if !cen.is_empty() {
            expected.insert(1, "LICENSES/EUPL-1.2.txt");
        }
        assert_eq!(written, expected, "{name}");
        assert_eq!(
            held.iter().any(|&(path, _)| path == CEN),
            !cen.is_empty(),
            "{name}"
        );
        let data: Vec<&str> = manifest
            .files
            .iter()
            .filter(|file| file.data)
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(data.len(), 5, "{name}: {data:?}");
        assert!(data.iter().all(|path| path.ends_with("_codedb.xml")));

        // The notice names the checkout and where the dates come from.
        let notice = held.iter().find(|(path, _)| *path == "NOTICE");
        let notice = String::from_utf8_lossy(notice.expect("a NOTICE").1);
        for part in [
            field(source, "commit"),
            field(source, "path_in_repo"),
            "as Mustang",
            "FeRD's publications",
        ] {
            assert!(notice.contains(part), "{name}: NOTICE lacks {part:?}");
        }

        // Five scenarios, each running the pin's schema and stylesheet, and its CEN stylesheet
        // after them where Mustang ran it.
        let scenarios = &pack.scenarios().scenarios;
        assert_eq!(scenarios.len(), 5, "{name}");
        let profiles = FACTURX_SCENARIOS.iter().filter(|s| s.0 != "XRECHNUNG");
        for (scenario, &(token, _, identifiers, _)) in scenarios.iter().zip(profiles) {
            assert_eq!(scenario.name, format!("Factur-X {version} {token}"));
            let schemas: Vec<&str> = scenario
                .schemas
                .iter()
                .map(|r| r.location.as_str())
                .collect();
            let schema = format!("schema/{directory}/{token}/FACTUR-X_{token}.xsd");
            assert_eq!(schemas, [schema.as_str()], "{name} {token}");
            let mut rules = vec![format!("xslt/{directory}/FACTUR-X_{token}.xslt")];
            if cen.contains(&token) {
                rules.push(CEN.to_owned());
            }
            assert_eq!(locations(scenario), rules, "{name} {token}");
            for identifier in identifiers {
                let admitted = format!("'{identifier}'");
                assert!(scenario.matcher.text.contains(&admitted), "{name} {token}");
            }
        }
    }
}

/// The pack `name` as `--load-only` writes it below the corpus.
#[cfg(feature = "loader")]
fn loaded_pack_bytes(corpus: &std::path::Path, name: &str) -> Vec<u8> {
    let path = corpus.join("packs").join(format!("{name}.pack"));
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; write it with `python3 tools/packs/build.py --load-only`",
            path.display()
        )
    })
}

#[cfg(feature = "loader")]
const FACTURX_XRECHNUNG: &str = "facturx-1.09.2-xrechnung-1.2-2.3";
#[cfg(feature = "loader")]
const CIUS: &str = "urn:cen.eu:en16931:2017#compliant#urn:xoev-de:kosit:standard:xrechnung_";
/// Per XRechnung version in the pack for the identifiers of 1.2 to 2.3: the version in the CIUS
/// identifier, the release of its stylesheet and the pin of the KoSIT configuration of that release.
#[cfg(feature = "loader")]
const XRECHNUNG_LEGACY: [(&str, &str, &str); 5] = [
    ("1.2", "1.2.2", "xrechnung-config-2019-12-30"),
    ("2.0", "2.0.1", "xrechnung-config-2020-12-31"),
    ("2.1", "2.1.1", "xrechnung-config-2021-11-15"),
    ("2.2", "2.2.0", "xrechnung-config-2022-11-15"),
    ("2.3", "2.3.1", "xrechnung-config-2023-05-12"),
];

#[cfg(feature = "loader")]
#[test]
fn facturx_xrechnung_pack_selects_each_cius_identifier() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    let bytes = loaded_pack_bytes(&corpus, FACTURX_XRECHNUNG);
    let pack = Pack::from_pack_file(&bytes).unwrap_or_else(|e| panic!("{FACTURX_XRECHNUNG}: {e}"));
    let manifest = pack.manifest();
    let ferd = entry(&entries, "facturx-zugferd-2.5.2");
    assert_eq!(manifest.name, FACTURX_XRECHNUNG);
    assert_eq!(manifest.version, "1.09.2");
    assert_eq!(manifest.family, "facturx-xrechnung");
    assert_eq!(manifest.source_url, field(ferd, "url"));
    assert_eq!(manifest.source_sha256, field(ferd, "sha256"));
    assert_eq!(manifest.valid_from, day("2026-09-01"));
    assert_eq!(manifest.valid_until, None);
    assert_eq!(manifest.licence, "Apache-2.0 AND EUPL-1.2");
    assert_eq!(manifest.scenario_origin, Origin::Notar);
    assert_eq!(
        manifest.notices,
        [
            "LICENSES/FeRD-usage-rights.html",
            "LICENSES/KoSIT-NOTICE",
            "LICENSES/KoSIT-NOTICE-2019-12-30",
            "NOTICE"
        ]
    );
    assert!(manifest.files.iter().all(|file| !file.data));
    let held = pack_file_entries(&bytes);
    assert_lists_every_file(&held, manifest);

    // The schema is FeRD's, each stylesheet the one of its release in that release's own
    // configuration, the CEN stylesheet and the report the current configuration's.
    let archive = pinned_members(&corpus, ferd);
    let current = pinned_members(&corpus, entry(&entries, "xrechnung-config-2026-08-31"));
    let notice_2019 = entry(&entries, "xrechnung-config-notice-2019-12-30");
    let mut written = Vec::new();
    for &(path, data) in &held {
        let own = held_stylesheet(path);
        match (archive.get(path), current.get(path), own) {
            _ if path == "scenarios.xml" => written.push(path),
            (Some(original), _, _) => assert!(data == original.as_slice(), "{path}"),
            (_, Some(original), _) => assert!(data == original.as_slice(), "{path}"),
            (_, _, Some((_, _, pin))) => {
                let members = pinned_members(&corpus, entry(&entries, pin));
                assert!(data == members[path].as_slice(), "{path}");
            }
            _ => written.push(path),
        }
    }
    written.sort_unstable();
    assert_eq!(
        written,
        [
            "LICENSES/Apache-2.0.txt",
            "LICENSES/EUPL-1.2.txt",
            "LICENSES/FeRD-usage-rights.html",
            "LICENSES/KoSIT-NOTICE",
            "LICENSES/KoSIT-NOTICE-2019-12-30",
            "NOTICE",
            "business-terms.xml",
            "manifest.xml",
            "messages.xml",
            "scenarios.xml",
        ]
    );
    let notice_file = content_of(&held, "LICENSES/KoSIT-NOTICE-2019-12-30");
    assert_eq!(sha256_hex(notice_file), field(notice_2019, "sha256"));
    let notice = String::from_utf8_lossy(content_of(&held, "NOTICE"));
    for pin in XRECHNUNG_LEGACY.map(|(_, _, pin)| pin) {
        let source = entry(&entries, pin);
        for part in [field(source, "url"), field(source, "sha256")] {
            assert!(notice.contains(part), "NOTICE lacks {part}");
        }
    }

    let set = pack.scenarios();
    assert_eq!(set.scenarios.len(), XRECHNUNG_LEGACY.len());
    for (version, release, _) in XRECHNUNG_LEGACY {
        let selected = set.select(&cii(&format!("{CIUS}{version}")));
        let selected = selected.unwrap_or_else(|| panic!("xrechnung_{version}: no scenario"));
        assert_eq!(
            selected.name,
            format!("Factur-X 1.09.2 XRECHNUNG {version}")
        );
        let schemas: Vec<&str> = selected
            .schemas
            .iter()
            .map(|r| r.location.as_str())
            .collect();
        assert_eq!(
            schemas,
            ["Schema/3_Factur-X_1.09.2_EN16931/Factur-X_1.09.2_EN16931.xsd"]
        );
        let stylesheet = format!("resources/xrechnung/{release}/xsl/XRechnung-CII-validation.xsl");
        assert_eq!(locations(selected), [CEN_CII, stylesheet.as_str()]);
    }
}

/// The XRechnung 1.2 to 2.3 row whose stylesheet lies at `path`.
#[cfg(feature = "loader")]
fn held_stylesheet(path: &str) -> Option<(&'static str, &'static str, &'static str)> {
    XRECHNUNG_LEGACY.into_iter().find(|&(_, release, _)| {
        path == format!("resources/xrechnung/{release}/xsl/XRechnung-CII-validation.xsl")
    })
}

#[cfg(feature = "loader")]
fn content_of<'a>(held: &[(&str, &'a [u8])], path: &str) -> &'a [u8] {
    held.iter()
        .find(|(p, _)| *p == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .1
}

/// Identifiers that are not whole identifiers of `identifiers`: with white space around, a longer
/// one, in capitals, and without `prefix`.
#[cfg(feature = "loader")]
fn near_misses(identifiers: &[&str], prefix: &str) -> Vec<String> {
    let mut found = Vec::new();
    for identifier in identifiers {
        found.push(format!("{identifier} "));
        found.push(format!(" {identifier}"));
        found.push(format!("{identifier}\n"));
        found.push(format!("{identifier}.1"));
        found.push(format!("{identifier}#extension"));
        found.push(identifier.to_uppercase());
        found.push(identifier.replacen(prefix, "", 1));
    }
    found
}

#[cfg(feature = "loader")]
#[test]
fn facturx_xrechnung_pack_selects_no_other_identifier() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let bytes = loaded_pack_bytes(&corpus, FACTURX_XRECHNUNG);
    let pack = Pack::from_pack_file(&bytes).expect("loads");
    let set = pack.scenarios();
    let own: Vec<String> = XRECHNUNG_LEGACY
        .map(|(version, ..)| format!("{CIUS}{version}"))
        .to_vec();
    let own: Vec<&str> = own.iter().map(String::as_str).collect();
    for near in near_misses(&own, "urn:cen.eu:en16931:2017#compliant#") {
        assert!(set.select(&cii(&near)).is_none(), "{near:?}");
    }
    for other in [
        format!("{CIUS}2.4"),
        format!("{CIUS}1."),
        CIUS.to_owned(),
        format!("{CIUS}3.0"),
        "urn:xeinkauf.de:kosit:xrechnung_2.3".to_owned(),
        "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0".to_owned(),
        FR_IDENTIFIER.to_owned(),
        "urn:cen.eu:en16931:2017".to_owned(),
        String::new(),
    ] {
        assert!(set.select(&cii(&other)).is_none(), "{other:?}");
    }
}

#[cfg(feature = "loader")]
const FR_CTC: &str = "fr-ctc-1.4.0.04";
#[cfg(feature = "loader")]
const FR_PIN: &str = "fr-ctc-france-rfe-1.4.0.04";
#[cfg(feature = "loader")]
const FR_IDENTIFIER: &str =
    "urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:1p0:extended-ctc-fr";
#[cfg(feature = "loader")]
const FR_ROOT: &str = "CII/1xsd-CII_D22B_uncoupled/CrossIndustryInvoice_100pD22B.xsd";
#[cfg(feature = "loader")]
const FR_STYLESHEETS: [&str; 2] = [
    "CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt",
    "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt",
];
#[cfg(feature = "loader")]
const FR_SOURCES: [&str; 2] = [
    "CII/EXTENDED-CTC-FR/schematron/EXTENDED-CTC-FR-CII.sch",
    "CII/EXTENDED-CTC-FR/schematron/BR-FR-Flux2-Schematron-CII.sch",
];
/// The directory of the checkout the pack's paths lie below.
#[cfg(feature = "loader")]
const FR_BASE: &str = "FNFE_RFE_INVOICE/";
#[cfg(feature = "loader")]
const FR_EXAMPLES: &str = "FNFE_RFE_INVOICE/Z.example/TEST/CII/EXTENDED-CTC-FR/";

#[cfg(feature = "loader")]
#[test]
fn fr_ctc_pack_holds_the_checkout_files_and_selects_its_identifier() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    let bytes = loaded_pack_bytes(&corpus, FR_CTC);
    let pack = Pack::from_pack_file(&bytes).unwrap_or_else(|e| panic!("{FR_CTC}: {e}"));
    let manifest = pack.manifest();
    let source = entry(&entries, FR_PIN);
    assert_eq!(manifest.name, FR_CTC);
    assert_eq!(manifest.version, "1.4.0.04");
    assert_eq!(manifest.family, "fr-ctc");
    assert_eq!(manifest.source_url, field(source, "url"));
    assert_eq!(manifest.source_sha256, field(source, "sha256"));
    assert_eq!(manifest.valid_from, day("2026-09-01"));
    assert_eq!(manifest.valid_until, None);
    assert_eq!(manifest.licence, "Apache-2.0");
    assert_eq!(manifest.scenario_origin, Origin::Notar);
    assert_eq!(manifest.notices, ["LICENSES/KoSIT-NOTICE", "NOTICE"]);
    assert!(manifest.files.iter().all(|file| !file.data));
    let held = pack_file_entries(&bytes);
    assert_lists_every_file(&held, manifest);

    // Everything from the checkout is its own bytes: the schema closure, both stylesheets and
    // their sources, and the licence.
    let checkout = pinned_members(&corpus, source);
    let kosit = pinned_members(&corpus, entry(&entries, "xrechnung-config-2026-08-31"));
    let mut written = Vec::new();
    let mut schemas = 0;
    for &(path, data) in &held {
        let own = checkout.get(&format!("{FR_BASE}{path}"));
        match path {
            "LICENSES/Apache-2.0.txt" => assert!(data == checkout["LICENSE"].as_slice()),
            "LICENSES/KoSIT-NOTICE" => {
                let notice = entry(&entries, "xrechnung-config-notice-2026-08-31");
                assert_eq!(sha256_hex(data), field(notice, "sha256"));
            }
            "resources/default-report.xsl" => {
                assert!(data == kosit[path].as_slice());
            }
            "manifest.xml" | "scenarios.xml" | "business-terms.xml" | "messages.xml" | "NOTICE" => {
                written.push(path);
            }
            _ => {
                let own = own.unwrap_or_else(|| panic!("{path} is not in the checkout"));
                assert!(data == own.as_slice(), "{path}");
                schemas += usize::from(path.ends_with(".xsd"));
            }
        }
    }
    written.sort_unstable();
    assert_eq!(
        written,
        [
            "NOTICE",
            "business-terms.xml",
            "manifest.xml",
            "messages.xml",
            "scenarios.xml"
        ]
    );
    // The root, the three modules it imports; the code-list schemas beside them are imported by none.
    assert_eq!(schemas, 4, "the schema closure of the root");
    let notice = String::from_utf8_lossy(content_of(&held, "NOTICE"));
    for part in [
        field(source, "url"),
        field(source, "commit"),
        field(source, "sha256"),
    ] {
        assert!(notice.contains(part), "NOTICE lacks {part}");
    }
    for path in [
        FR_ROOT,
        FR_STYLESHEETS[0],
        FR_STYLESHEETS[1],
        FR_SOURCES[0],
        FR_SOURCES[1],
    ] {
        assert!(
            notice.contains(&format!("  {path}\n")),
            "NOTICE lacks {path}"
        );
    }
    assert!(held.iter().all(|&(path, _)| !path.contains("_WARNING")));

    // One scenario: FNFE's schema, then its two stylesheets; no scenario names a source.
    let set = pack.scenarios();
    let [scenario] = &set.scenarios[..] else {
        panic!("one scenario");
    };
    assert_eq!(scenario.name, "France CTC 1.4.0.04 EXTENDED-CTC-FR");
    let selected = set.select(&cii(FR_IDENTIFIER)).expect("selects");
    assert_eq!(selected.name, scenario.name);
    let schemas: Vec<&str> = selected
        .schemas
        .iter()
        .map(|r| r.location.as_str())
        .collect();
    assert_eq!(schemas, [FR_ROOT]);
    assert_eq!(locations(selected), FR_STYLESHEETS);
    assert!(pack.schema_set(FR_ROOT).is_some());
    for source in FR_SOURCES {
        assert!(!locations(selected).contains(&source));
    }
}

#[cfg(feature = "loader")]
#[test]
fn fr_ctc_pack_selects_no_other_identifier() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let bytes = loaded_pack_bytes(&corpus, FR_CTC);
    let pack = Pack::from_pack_file(&bytes).expect("loads");
    let set = pack.scenarios();
    for near in near_misses(&[FR_IDENTIFIER], "urn:cen.eu:en16931:2017#conformant#") {
        assert!(set.select(&cii(&near)).is_none(), "{near:?}");
    }
    for other in [
        format!("{CIUS}2.3"),
        "urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:1p0:extended-ctc-fr:other".to_owned(),
        "urn:cen.eu:en16931:2017#compliant#urn.cpro.gouv.fr:1p0:extended-ctc-fr".to_owned(),
        "urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:2p0:extended-ctc-fr".to_owned(),
        "urn.cpro.gouv.fr:1p0:extended-ctc-fr".to_owned(),
        "urn:cen.eu:en16931:2017#conformant#extended".to_owned(),
        "urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended".to_owned(),
        "urn:cen.eu:en16931:2017".to_owned(),
        String::new(),
    ] {
        assert!(set.select(&cii(&other)).is_none(), "{other:?}");
    }
}

#[cfg(feature = "loader")]
#[test]
fn fr_ctc_examples_validate_without_an_error() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let bytes = loaded_pack_bytes(&corpus, FR_CTC);
    let pack = Pack::from_pack_file(&bytes).expect("loads");
    let entries = manifest_entries();
    let checkout = pinned_members(&corpus, entry(&entries, FR_PIN));
    let examples: Vec<(&String, &Vec<u8>)> = checkout
        .iter()
        .filter(|(name, _)| name.starts_with(FR_EXAMPLES) && name.ends_with(".xml"))
        .collect();
    assert_eq!(examples.len(), 5, "FNFE's examples of the profile");

    let (now, zone) = fixed_clock();
    let mut options = RunOptions::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.resolver = Some(pack.resolver());
    for (name, bytes) in examples {
        let input = notar_xml::parse(bytes, &notar_xml::Options::default()).expect(name);
        let scenario = pack
            .scenarios()
            .select(&input)
            .unwrap_or_else(|| panic!("{name}: no scenario"));
        assert_eq!(
            scenario.name, "France CTC 1.4.0.04 EXTENDED-CTC-FR",
            "{name}"
        );
        let set = pack.schema_set(&scenario.schemas[0].location).expect(name);
        let found: Vec<String> = set
            .validate(&input)
            .iter()
            .map(|f| f.message.clone())
            .collect();
        assert!(found.is_empty(), "{name}: schema: {found:?}");
        let mut asserted = 0;
        for location in locations(scenario) {
            let stylesheet = pack.stylesheet(location).expect("compiled");
            let result = stylesheet.run(&input, &options).expect(name);
            let output = notar_schematron::read(&result).expect(name);
            for entry in &output.entries {
                let (notar_schematron::Entry::FailedAssert(a)
                | notar_schematron::Entry::SuccessfulReport(a)) = entry
                else {
                    continue;
                };
                asserted += 1;
                // The KoSIT level mapping: only these flags are below an error.
                let below = matches!(
                    a.flag.as_deref(),
                    Some("warning" | "warn" | "information" | "info")
                );
                assert!(below, "{name}: {location}: {:?} {}", a.id, a.text);
            }
        }
        println!("{name}: {asserted} findings below an error");
    }
}

/// The directory of the stylesheet of the profile `(directory, token)`.
fn stylesheet_directory(directory: &str, token: &str) -> String {
    format!("Schema/{directory}/_XSLT_{token}")
}

fn profile_stylesheet(directory: &str, token: &str) -> String {
    let beside = stylesheet_directory(directory, token);
    format!("{beside}/FACTUR-X_{token}.xslt")
}

#[test]
fn embedded_manifest_facturx_states_licence_source_and_data_files() {
    let held = pack_named(FACTURX);
    let pack = Pack::load(held.files).expect("loads");
    let manifest = pack.manifest();
    assert_eq!(manifest.name, FACTURX);
    assert_eq!(manifest.version, "1.09.2");
    assert_eq!(manifest.family, "facturx");
    assert_eq!(
        manifest.source_url,
        "https://www.ferd-net.de/publikationen-produkte/publikationen/detailseite/zugferd-252-english"
    );
    assert_eq!(
        manifest.source_sha256,
        "03c335f0b898a66a14d2548ee5dfe72504d0138a732c4e67e805866f45fc5ebf"
    );
    assert_eq!(manifest.valid_from, day("2026-09-01"));
    assert_eq!(manifest.valid_until, None);
    assert_eq!(manifest.licence, "Apache-2.0 AND EUPL-1.2");
    let apache = "LICENSES/Apache-2.0.txt";
    let eupl = "LICENSES/EUPL-1.2.txt";
    assert_eq!(
        manifest.licence_texts,
        [
            ("Apache-2.0".to_owned(), apache.to_owned()),
            ("EUPL-1.2".to_owned(), eupl.to_owned())
        ]
    );
    assert_eq!(content(held, eupl), content(pack_named(EN16931), eupl));
    assert_eq!(
        sha256_hex(content(held, apache)),
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
    );
    let notices = [
        "LICENSES/FeRD-usage-rights.html",
        "LICENSES/KoSIT-NOTICE",
        "NOTICE",
    ];
    assert_eq!(manifest.notices, notices);
    for path in notices {
        assert!(!content(held, path).is_empty(), "{path}");
    }
    assert_eq!(manifest.scenario_file, "scenarios.xml");
    assert_eq!(manifest.scenario_origin, Origin::Notar);
    let written = String::from_utf8_lossy(content(held, "manifest.xml"));
    assert!(written.contains("<precompiled/>"));
    let data: Vec<&str> = manifest
        .files
        .iter()
        .filter(|file| file.data)
        .map(|file| file.path.as_str())
        .collect();
    let codedbs = PROFILES.map(|(directory, token)| {
        let beside = stylesheet_directory(directory, token);
        format!("{beside}/FACTUR-X_{token}_codedb.xml")
    });
    assert_eq!(data, codedbs);
    assert_lists_every_file(held.files, manifest);

    let notice = std::str::from_utf8(content(held, "NOTICE")).expect("UTF-8");
    for part in [
        manifest.source_url.as_str(),
        manifest.source_sha256.as_str(),
        "https://www.ferd-net.de/ueber-uns/ressourcen-1/veroeffentlichungen/haftungsausschluss-und-nutzungsrechte",
        "Für die Nutzung der Technischen Artefakte (Schemata und Schematron) des ZUGFeRD-Standards \
         gelten die Apache 2.0 Lizenzbedingungen.",
        "diese Wiedergabe mit der Erlaubnis des CEN und des DIN als Inhaber des Copyrights erfolgt.",
        "Notar is an application of the EN 16931 and Factur-X publications. Reproduced with the \
         permission of CEN and DIN as holders of the copyright.",
        "from the KoSIT validator configuration",
        "resources/default-report.xsl\n    Licence: Apache-2.0",
        "resources/cii/16b/xsl/EN16931-CII-validation.xsl\n    Licence: EUPL-1.2",
        "resources/xrechnung/3.0.2/xsl/XRechnung-CII-validation.xsl\n    Licence: Apache-2.0",
        "scenarios.xml, business-terms.xml and messages.xml are Notar's own work",
        "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\nother \
         file is an unchanged copy.",
    ] {
        assert!(notice.contains(part), "{part}");
    }

    // FeRD's Schematron sources and the code list beside each: listed and named as unchanged
    // copies, parsed at no load, and run by no scenario.
    let archive = corpus_root()
        .map(|corpus| pinned_members(&corpus, entry(&manifest_entries(), "facturx-zugferd-2.5.2")));
    for (directory, token) in PROFILES {
        let beside = format!("Schema/{directory}/FACTUR-X_{token}");
        let stylesheet_codedb = format!(
            "{}/FACTUR-X_{token}_codedb.xml",
            stylesheet_directory(directory, token)
        );
        for path in [format!("{beside}.sch"), format!("{beside}_codedb.xml")] {
            let listed = manifest.files.iter().find(|file| file.path == path);
            let listed = listed.unwrap_or_else(|| panic!("{path} is not listed"));
            assert!(!listed.data, "{path}");
            assert!(notice.contains(&format!("  {path}\n")), "{path}");
            if let Some(archive) = &archive {
                assert_eq!(content(held, &path), archive[&path].as_slice(), "{path}");
            }
            for scenario in &pack.scenarios().scenarios {
                let named = locations(scenario)
                    .into_iter()
                    .chain(scenario.schemas.iter().map(|r| r.location.as_str()));
                assert!(!named.into_iter().any(|l| l == path), "{path}");
            }
        }
        let own = format!("{beside}_codedb.xml");
        assert_eq!(content(held, &own), content(held, &stylesheet_codedb));
    }
}

/// A CII invoice that names the guideline `identifier`.
fn cii(identifier: &str) -> Document {
    let text = format!(
        "<rsm:CrossIndustryInvoice \
         xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\" \
         xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\">\
         <rsm:ExchangedDocumentContext><ram:GuidelineSpecifiedDocumentContextParameter>\
         <ram:ID>{identifier}</ram:ID>\
         </ram:GuidelineSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext>\
         </rsm:CrossIndustryInvoice>"
    );
    notar_xml::parse(text.as_bytes(), &notar_xml::Options::default()).expect("parses")
}

fn shared<T: Send + Sync>(_: &T) {}

#[test]
fn profile_scenarios_select_each_admitted_identifier() {
    let pack = Pack::load(pack_named(FACTURX).files).expect("loads");
    let set = pack.scenarios();
    assert_eq!(set.scenarios.len(), FACTURX_SCENARIOS.len());
    for (token, directory, identifiers, kosit) in FACTURX_SCENARIOS {
        let own = (token != "XRECHNUNG").then(|| profile_stylesheet(directory, token));
        let stylesheets: Vec<&str> = own
            .iter()
            .map(String::as_str)
            .chain(kosit.to_vec())
            .collect();
        for &identifier in identifiers {
            let selected = set.select(&cii(identifier)).expect(identifier);
            assert_eq!(selected.name, format!("Factur-X 1.09.2 {token}"));
            let [schema] = &selected.schemas[..] else {
                panic!("{token}: one schema");
            };
            let root = format!("Schema/{directory}/{}.xsd", &directory[2..]);
            assert_eq!(schema.location, root);
            assert_eq!(locations(selected), stylesheets, "{identifier}");
            // The version of the one family under the name of the other, or a longer identifier.
            let near = if identifier.contains(":1p0:") {
                identifier.replace(":1p0:", ":2p0:")
            } else if identifier.contains(":2p0:") {
                identifier.replace(":2p0:", ":1p0:")
            } else {
                format!("{identifier}:other")
            };
            assert!(set.select(&cii(&near)).is_none(), "{near}");
        }
    }
    let ubl = b"<Invoice xmlns=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2\" \
        xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">\
        <cbc:CustomizationID>urn:cen.eu:en16931:2017</cbc:CustomizationID></Invoice>";
    let ubl = notar_xml::parse(ubl, &notar_xml::Options::default()).expect("parses");
    assert!(set.select(&ubl).is_none());
}

#[test]
fn profile_scenarios_select_ferd_samples() {
    let Some(corpus) = corpus_root() else { return };
    let archive = pinned_members(&corpus, entry(&manifest_entries(), "facturx-zugferd-2.5.2"));
    let pack = Pack::load(pack_named(FACTURX).files).expect("loads");
    let (mut selected, mut unselected) = (0, Vec::new());
    for (name, bytes) in &archive {
        // `Examples/<n>. <profile>/…`
        let Some(sample) = name.strip_prefix("Examples/") else {
            continue;
        };
        if !sample.ends_with(".xml") {
            continue;
        }
        let index: usize = sample.split('.').next().expect(name).parse().expect(name);
        let document = notar_xml::parse(bytes, &notar_xml::Options::default()).expect(name);
        match pack.scenarios().select(&document) {
            Some(scenario) => {
                let token = FACTURX_SCENARIOS[index].0;
                assert_eq!(scenario.name, format!("Factur-X 1.09.2 {token}"), "{name}");
                selected += 1;
            }
            None => unselected.push(name.as_str()),
        }
    }
    assert_eq!(selected, 60, "{unselected:?}");
    // The one sample under the XRechnung 2.1 identifier.
    assert_eq!(unselected.len(), 1, "{unselected:?}");
    let sample = String::from_utf8_lossy(&archive[unselected[0]]);
    assert!(sample.contains("xrechnung_2.1<"), "{unselected:?}");
}

#[test]
fn facturx_codedb_resolves_beside_stylesheet_and_matches_saxon() {
    let pack = Pack::load(pack_named(FACTURX).files).expect("loads");
    let resolve = pack.resolver();
    for (index, (directory, token)) in PROFILES.into_iter().enumerate() {
        let stylesheet = profile_stylesheet(directory, token);
        let href = format!("FACTUR-X_{token}_codedb.xml");
        let found = resolve(&href, Some(&stylesheet)).expect(&href);
        let path = format!("{}/{href}", stylesheet_directory(directory, token));
        let by_name = resolve(&path, None).expect(&path);
        assert!(Arc::ptr_eq(&found, &by_name), "{href}");
        let (directory, token) = PROFILES[(index + 1) % PROFILES.len()];
        let other = profile_stylesheet(directory, token);
        assert!(
            resolve(&href, Some(&other)).is_none(),
            "{href} from {other}"
        );
    }

    let Some(corpus) = corpus_root() else { return };
    let recorded = read_reference(
        &corpus.join("expectations"),
        Reference::Saxon,
        &manifest_sha256(),
    );
    let recorded = recorded.unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    let documents = corpus_documents(&corpus);
    let (now, zone) = fixed_clock();
    let mut options = RunOptions::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.resolver = Some(resolve);
    for (directory, token) in PROFILES {
        let location = profile_stylesheet(directory, token);
        let key = format!("facturx-zugferd-2.5.2/{location}");
        let (name, expected) = recorded
            .iter()
            .filter_map(|recording| match &recording.outcome {
                Outcome::Saxon {
                    stylesheet,
                    result: SaxonResult::Svrl(svrl),
                } if *stylesheet == key => Some((recording.document.as_str(), svrl)),
                _ => None,
            })
            .min()
            .unwrap_or_else(|| panic!("no recording of {key}"));
        let input = notar_xml::parse(member(&documents, name), &notar_xml::Options::default());
        let input = input.expect(name).with_base_uri(name);
        let stylesheet = pack.stylesheet(&location).expect("compiled");
        let result = stylesheet.run(&input, &options).expect(name);
        let svrl = canonical_svrl(&result).expect(name);
        assert_eq!(&svrl, expected, "{key} on {name}");
    }
}

#[test]
fn facturx_schema_resources_stay_in_profile_directory() {
    let held = pack_named(FACTURX);
    let pack = Pack::load(held.files).expect("loads");
    let scenarios = &pack.scenarios().scenarios;
    assert_eq!(scenarios.len(), FACTURX_SCENARIOS.len());
    let mut reached = BTreeSet::new();
    for (scenario, (_, directory, ..)) in scenarios.iter().zip(FACTURX_SCENARIOS) {
        let [resource] = &scenario.schemas[..] else {
            panic!("{}: one schema", scenario.name);
        };
        let root = format!("Schema/{directory}/{}.xsd", &directory[2..]);
        assert_eq!(resource.location, root);
        let found = closure(&pack, &root);
        assert_eq!(found.len(), 4, "{found:?}");
        for path in &found {
            let (beside, _) = path.rsplit_once('/').expect("a directory");
            assert_eq!(beside, format!("Schema/{directory}"));
            assert_eq!(pack.schema(path), Some(content(held, path)), "{path}");
        }
        reached.extend(found);
    }
    let schemas = held.files.iter().map(|&(path, _)| path);
    let schemas: BTreeSet<&str> = schemas.filter(|path| path.ends_with(".xsd")).collect();
    assert!(reached.iter().eq(schemas), "{reached:?}");
}

#[test]
fn embedded_manifest_shared_files_are_included_once() {
    let report = "resources/default-report.xsl";
    assert!(std::ptr::eq(
        content(pack_named(EN16931), report),
        content(pack_named(FACTURX), report)
    ));
    for path in [CEN_CII, XRECHNUNG_CII, "LICENSES/EUPL-1.2.txt"] {
        let (one, other) = (pack_named(XRECHNUNG), pack_named(FACTURX));
        assert!(
            std::ptr::eq(content(one, path), content(other, path)),
            "{path}"
        );
    }
    for path in [CEN_CII, CEN_UBL, CII_ROOT, "LICENSES/Apache-2.0.txt"] {
        let (one, other) = (pack_named(EN16931), pack_named(XRECHNUNG));
        assert!(
            std::ptr::eq(content(one, path), content(other, path)),
            "{path}"
        );
    }
}

fn locations(scenario: &Scenario) -> Vec<&str> {
    let schematrons = scenario.schematrons.iter();
    schematrons.map(|r| r.location.as_str()).collect()
}

#[test]
fn load_embedded_compiles_each_named_stylesheet_once() {
    let xrechnung = Pack::load(pack_named(XRECHNUNG).files).expect("loads");
    let en16931 = Pack::load(pack_named(EN16931).files).expect("loads");
    shared(&xrechnung);
    let facturx = Pack::load(pack_named(FACTURX).files).expect("loads");
    let all = [
        CEN_CII,
        CEN_UBL,
        XRECHNUNG_CII,
        "resources/xrechnung/3.0.2/xsl/XRechnung-UBL-validation.xsl",
    ];
    let mut profiles: Vec<String> = PROFILES
        .map(|(directory, token)| profile_stylesheet(directory, token))
        .into();
    profiles.extend([CEN_CII.to_owned(), XRECHNUNG_CII.to_owned()]);
    let profiles: Vec<&str> = profiles.iter().map(String::as_str).collect();
    for (pack, scenarios, named, compiled) in [
        (&xrechnung, 11, 19, &all[..]),
        (&en16931, 3, 3, &all[..2]),
        (&facturx, 6, 7, &profiles[..]),
    ] {
        let set = pack.scenarios();
        assert_eq!(set.scenarios.len(), scenarios);
        let elements: usize = set.scenarios.iter().map(|s| s.schematrons.len()).sum();
        assert_eq!(elements, named);
        let found: Vec<&str> = pack.stylesheets().map(|(location, _)| location).collect();
        assert_eq!(found, compiled);
        for (location, stylesheet) in pack.stylesheets() {
            assert_eq!(stylesheet.base_uri.as_deref(), Some(location));
        }
        for report in [
            "resources/xrechnung-report.xsl",
            "resources/default-report.xsl",
        ] {
            assert!(pack.stylesheet(report).is_none(), "{report}");
        }
        assert_eq!(
            set.no_scenario_report.location,
            "resources/default-report.xsl"
        );
    }
}

#[test]
fn load_embedded_en16931_scenarios_read_alike() {
    let xrechnung = Pack::load(pack_named(XRECHNUNG).files).expect("loads");
    let en16931 = Pack::load(pack_named(EN16931).files).expect("loads");
    let read = |pack: &Pack| -> Vec<String> {
        pack.scenarios()
            .scenarios
            .iter()
            .filter(|s| s.name.starts_with("EN16931 ("))
            .map(|s| {
                let accept = s.accept.as_ref().map(|a| &a.text);
                let levels = s.report.as_ref().map(|r| &r.custom_levels);
                format!(
                    "{}|{}|{:?}|{accept:?}|{levels:?}",
                    s.name,
                    s.matcher.text,
                    locations(s)
                )
            })
            .collect()
    };
    let own = read(&en16931);
    assert_eq!(own.len(), 3);
    assert_eq!(own, read(&xrechnung));
}

const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const SCENARIOS: &str = r#"<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios" frameworkVersion="1.0.0">
<name>Fixture</name><date>2026-01-01</date><description><p>d</p></description>
<scenario><name>one</name><match>/r</match>
<validateWithXmlSchema><resource><name>schema</name><location>xsd/s.xsd</location></resource></validateWithXmlSchema>
<validateWithSchematron><resource><name>rules</name><location>xsl/s.xsl</location></resource></validateWithSchematron>
<createReport><resource><name>report</name><location>xsl/report.xsl</location></resource></createReport>
</scenario>
<noScenarioReport><resource><name>default</name><location>xsl/default.xsl</location></resource></noScenarioReport>
</scenarios>"#;

const STYLESHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="2.0">
<xsl:template match="/"><o v="{document('../codes/list.xml')/codes/c}"/></xsl:template>
</xsl:stylesheet>"#;

const LIST: &str = "<codes><c>A</c></codes>";

const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="inc.xsd"/>
<xs:import namespace="urn:imp" schemaLocation="../common/imp.xsd"/>
<xs:import namespace="urn:elsewhere"/>
</xs:schema>"#;

const MODULE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;

const IMPORTED: &str =
    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:imp"/>"#;

/// A pack as (path, content) pairs.
type Files = Vec<(String, String)>;

/// A loadable pack: the report stylesheets are no stylesheets, so compiling one fails.
fn fixture() -> Files {
    let mut files: Files = [
        ("LICENSES/L.txt", "licence"),
        ("NOTICE", "notice"),
        ("codes/list.xml", LIST),
        ("scenarios.xml", SCENARIOS),
        ("xsl/default.xsl", "<not-compiled/>"),
        ("xsl/report.xsl", "<not-compiled/>"),
        ("xsl/s.xsl", STYLESHEET),
        ("xsd/s.xsd", SCHEMA),
        ("xsd/inc.xsd", MODULE),
        ("common/imp.xsd", IMPORTED),
    ]
    .map(|(path, content)| (path.to_owned(), content.to_owned()))
    .into();
    let listed: String = files
        .iter()
        .map(|(path, content)| {
            let kind = if path.starts_with("codes/") {
                r#" kind="data""#
            } else {
                ""
            };
            let digest = sha256_hex(content.as_bytes());
            format!("<file path=\"{path}\" sha256=\"{digest}\"{kind}/>\n")
        })
        .collect();
    let manifest = format!(
        r#"<pack name="fixture-1" version="1" family="fixture">
<source url="https://example.invalid/a.zip" sha256="{HASH}"/>
<validity start="2026-08-31"/>
<licence expression="Apache-2.0">
<text spdx="Apache-2.0" file="LICENSES/L.txt"/>
<notice file="NOTICE"/>
</licence>
<scenarios file="scenarios.xml" origin="published"/>
<precompiled/>
{listed}</pack>"#
    );
    files.push(("manifest.xml".to_owned(), manifest));
    files
}

/// The fixture with `from` replaced by `to` in the file `path`, the manifest unchanged.
fn tampered(path: &str, from: &str, to: &str) -> Files {
    let mut files = fixture();
    let (_, content) = files
        .iter_mut()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("no {path}"));
    assert!(content.contains(from), "{path} holds no {from}");
    *content = content.replacen(from, to, 1);
    files
}

/// As [`tampered`], with the manifest listing the new digest of the file.
fn changed(path: &str, from: &str, to: &str) -> Files {
    let mut files = tampered(path, from, to);
    if path != "manifest.xml" {
        let digest = |files: &Files| {
            let (_, content) = files.iter().find(|(p, _)| p == path).expect("held");
            sha256_hex(content.as_bytes())
        };
        let listed = |digest: String| format!("path=\"{path}\" sha256=\"{digest}\"");
        let (old, new) = (listed(digest(&fixture())), listed(digest(&files)));
        let manifest = &mut files.last_mut().expect("the manifest is last").1;
        assert!(manifest.contains(&old), "{path} is not listed");
        *manifest = manifest.replace(&old, &new);
    }
    files
}

fn without(path: &str) -> Files {
    let mut files = fixture();
    let before = files.len();
    files.retain(|(p, _)| p != path);
    assert_eq!(files.len(), before - 1, "no {path}");
    files
}

/// The fixture without `path`, neither given nor listed.
fn dropped(path: &str) -> Files {
    unlisted(without(path), path)
}

/// `files` with `path` taken off the manifest.
fn unlisted(mut files: Files, path: &str) -> Files {
    let manifest = &mut files.last_mut().expect("the manifest is last").1;
    let start = manifest.find(&format!("<file path=\"{path}\" sha256=\""));
    let start = start.unwrap_or_else(|| panic!("{path} is not listed"));
    let end = start + manifest[start..].find('\n').expect("a line") + 1;
    manifest.replace_range(start..end, "");
    files
}

fn load(files: &Files) -> Result<Pack, Error> {
    let borrowed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_bytes()))
        .collect();
    Pack::load(&borrowed)
}

fn day(text: &str) -> Date {
    Date::parse(text).unwrap_or_else(|| panic!("{text} is a date"))
}

/// The cause of refusing `files`, which names `file`.
fn refused(files: &Files, file: &str) -> Cause {
    match load(files) {
        Err(Error::Pack { file: named, cause }) => {
            assert_eq!(named, file, "{cause:?}");
            cause
        }
        other => panic!("{file}: {other:?}"),
    }
}

#[test]
fn manifest_every_field_is_read() {
    let pack = load(&fixture()).expect("the fixture loads");
    let manifest = pack.manifest();
    assert_eq!(manifest.name, "fixture-1");
    assert_eq!(manifest.version, "1");
    assert_eq!(manifest.family, "fixture");
    assert_eq!(manifest.source_url, "https://example.invalid/a.zip");
    assert_eq!(manifest.source_sha256, HASH);
    assert_eq!(manifest.valid_from, day("2026-08-31"));
    assert_eq!(manifest.valid_until, None);
    assert_eq!(manifest.licence, "Apache-2.0");
    assert_eq!(
        manifest.licence_texts,
        [("Apache-2.0".to_owned(), "LICENSES/L.txt".to_owned())]
    );
    assert_eq!(manifest.notices, ["NOTICE"]);
    assert_eq!(manifest.scenario_file, "scenarios.xml");
    assert_eq!(manifest.scenario_origin, Origin::Published);
    let paths: Vec<(&str, bool)> = manifest
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.data))
        .collect();
    assert_eq!(paths[2], ("codes/list.xml", true));
    assert_eq!(paths[6], ("xsl/s.xsl", false));
    assert_eq!(paths.len(), 10);
    let held = fixture();
    for file in &manifest.files {
        let (_, content) = held.iter().find(|(p, _)| *p == file.path).expect("held");
        assert_eq!(file.sha256, sha256_hex(content.as_bytes()), "{}", file.path);
    }
    assert_eq!(pack.scenarios().name, "Fixture");
}

#[test]
fn manifest_dated_validity_end_and_notar_origin() {
    let mut files = changed(
        "manifest.xml",
        r#"<validity start="2026-08-31"/>"#,
        r#"<validity start="2026-08-31" end="2027-01-31"/>"#,
    );
    let manifest = &mut files.last_mut().expect("the manifest is last").1;
    *manifest = manifest.replace(r#"origin="published""#, r#"origin="notar""#);
    let pack = load(&files).expect("loads");
    assert_eq!(pack.manifest().valid_until, Some(day("2027-01-31")));
    assert_eq!(pack.manifest().scenario_origin, Origin::Notar);
}

const TERMS: &str = "business-terms.xml";

const MAPPING: &str = r#"<terms><artefact location="xsl/s.xsl"><rule id="R-1" terms="BT-1 BG-2"/><rule id="R-2" terms="BT-X-3"/></artefact></terms>"#;

/// The fixture with `body` as its mapping file, named by the manifest and listed in it.
fn with_terms(body: &str) -> Files {
    let mut files = fixture();
    let digest = sha256_hex(body.as_bytes());
    let manifest = &mut files.last_mut().expect("the manifest is last").1;
    *manifest = manifest
        .replace(
            "<precompiled/>",
            &format!("<terms file=\"{TERMS}\"/>\n<precompiled/>"),
        )
        .replace(
            "</pack>",
            &format!("<file path=\"{TERMS}\" sha256=\"{digest}\"/>\n</pack>"),
        );
    files.insert(0, (TERMS.to_owned(), body.to_owned()));
    files
}

#[test]
fn business_terms_read_per_artefact_and_rule() {
    let pack = load(&with_terms(MAPPING)).expect("the mapping loads");
    assert_eq!(pack.manifest().terms_file.as_deref(), Some(TERMS));
    assert_eq!(pack.business_terms("xsl/s.xsl", "R-1"), ["BT-1", "BG-2"]);
    assert_eq!(pack.business_terms("xsl/s.xsl", "R-2"), ["BT-X-3"]);
    assert!(pack.business_terms("xsl/s.xsl", "R-3").is_empty());
    assert!(pack.business_terms("xsl/other.xsl", "R-1").is_empty());

    let xrechnung = Pack::load(pack_named(XRECHNUNG).files).expect("loads");
    let en16931 = Pack::load(pack_named(EN16931).files).expect("loads");
    let ubl = "resources/xrechnung/3.0.2/xsl/XRechnung-UBL-validation.xsl";
    assert_eq!(xrechnung.business_terms(ubl, "BR-DE-15"), ["BT-10"]);
    assert_eq!(
        xrechnung.business_terms(ubl, "BR-DE-16"),
        ["BT-31", "BT-32", "BG-11"]
    );
    assert!(en16931.business_terms(CEN_UBL, "BR-08").is_empty());
    assert_eq!(en16931.business_terms(CEN_CII, "BR-08"), ["BG-5"]);
    assert!(en16931.business_terms(CEN_UBL, "BR-CL-01").is_empty());
}

#[test]
fn business_terms_file_refused() {
    let absent = {
        let mut files = with_terms(MAPPING);
        files.retain(|(path, _)| path != TERMS);
        files
    };
    assert!(matches!(refused(&absent, TERMS), Cause::Missing));
    let not_listed = unlisted(with_terms(MAPPING), TERMS);
    assert!(matches!(refused(&not_listed, TERMS), Cause::Unlisted));

    let artefact = |inner: &str| {
        format!(r#"<terms><artefact location="xsl/s.xsl">{inner}</artefact></terms>"#)
    };
    let cases = [
        ("not well-formed", "<terms>".to_owned()),
        ("empty", "<terms/>".to_owned()),
        ("text", "<terms>x</terms>".to_owned()),
        ("wrong root", "<mapping/>".to_owned()),
        ("unknown element", artefact("<surprise/>")),
        (
            "unknown attribute",
            artefact(r#"<rule id="R" terms="BT-1" x="y"/>"#),
        ),
        ("rule without terms", artefact(r#"<rule id="R"/>"#)),
        (
            "rule with an empty list",
            artefact(r#"<rule id="R" terms=" "/>"#),
        ),
        (
            "repeated rule",
            artefact(r#"<rule id="R" terms="BT-1"/><rule id="R" terms="BT-2"/>"#),
        ),
        (
            "repeated artefact",
            r#"<terms><artefact location="xsl/s.xsl"/><artefact location="xsl/s.xsl"/></terms>"#
                .to_owned(),
        ),
        (
            "foreign artefact",
            r#"<terms><artefact location="xsl/report.xsl"/></terms>"#.to_owned(),
        ),
        (
            "schema as artefact",
            r#"<terms><artefact location="xsd/s.xsd"/></terms>"#.to_owned(),
        ),
        (
            "unknown artefact",
            r#"<terms><artefact location="xsl/none.xsl"/></terms>"#.to_owned(),
        ),
    ];
    for (what, body) in cases {
        let files = with_terms(&body);
        let cause = refused(&files, TERMS);
        assert!(
            matches!(cause, Cause::Content { .. } | Cause::Xml(_)),
            "{what}: {cause:?}"
        );
    }
}

#[test]
fn business_terms_optional_in_manifest() {
    let pack = load(&fixture()).expect("the fixture loads");
    assert_eq!(pack.manifest().terms_file, None);
    assert!(pack.business_terms("xsl/s.xsl", "R-1").is_empty());
}

const MESSAGES: &str = "messages.xml";
const GERMAN: &str = "messages-de.xml";

const ENGLISH_TEXTS: &str = r#"<messages><message rule="R-1" text="Value {1} is not in {2}"/><message text="Element {1} is not used"/></messages>"#;

const GERMAN_TEXTS: &str = r#"<messages>
<message rule="R-1" text="Value {1} is not in {2}"> {2} enthält {1} nicht </message>
<message text="Element {1} is not used">Element {1} wird nicht verwendet</message>
</messages>"#;

/// The fixture whose manifest names `english` as its message file and, when given, `german`.
fn with_messages(english: &str, german: Option<&str>) -> Files {
    let mut files = fixture();
    let mut added = vec![(MESSAGES, english)];
    added.extend(german.map(|body| (GERMAN, body)));
    let attributes = if german.is_some() {
        format!(r#"file="{MESSAGES}" german="{GERMAN}""#)
    } else {
        format!(r#"file="{MESSAGES}""#)
    };
    let listed: String = added
        .iter()
        .map(|(path, body)| {
            let digest = sha256_hex(body.as_bytes());
            format!("<file path=\"{path}\" sha256=\"{digest}\"/>\n")
        })
        .collect();
    let manifest = &mut files.last_mut().expect("the manifest is last").1;
    *manifest = manifest
        .replace(
            "<precompiled/>",
            &format!("<messages {attributes}/>\n<precompiled/>"),
        )
        .replace("</pack>", &format!("{listed}</pack>"));
    for (path, body) in added {
        files.insert(0, (path.to_owned(), body.to_owned()));
    }
    files
}

#[test]
fn pack_german_texts_are_read() {
    let pack = load(&with_messages(ENGLISH_TEXTS, Some(GERMAN_TEXTS))).expect("loads");
    assert_eq!(pack.manifest().messages_file.as_deref(), Some(MESSAGES));
    assert_eq!(pack.manifest().german_file.as_deref(), Some(GERMAN));
    let german = pack.german().expect("the pack carries German texts");
    let [first, second] = german.entries() else {
        panic!("{:?}", german.entries());
    };
    assert_eq!(first.rule.as_deref(), Some("R-1"));
    let found = first
        .english
        .captures("Value 3 is not\n in  X")
        .expect("matches");
    assert_eq!(first.translation.render(&found), "X enthält 3 nicht");
    assert_eq!(second.rule, None);
    let found = second
        .english
        .captures("Element e is not used")
        .expect("matches");
    assert_eq!(
        second.translation.render(&found),
        "Element e wird nicht verwendet"
    );
}

#[test]
fn pack_german_texts_are_optional() {
    let without = load(&with_messages(ENGLISH_TEXTS, None)).expect("loads");
    assert_eq!(without.manifest().messages_file.as_deref(), Some(MESSAGES));
    assert_eq!(without.manifest().german_file, None);
    assert!(without.german().is_none());
    let bare = load(&fixture()).expect("loads");
    assert_eq!(bare.manifest().messages_file, None);
    assert!(bare.german().is_none());
    for name in [EN16931, XRECHNUNG, FACTURX] {
        let pack = Pack::load(pack_named(name).files).expect("loads");
        assert!(pack.german().is_none(), "{name}");
    }
}

#[test]
fn pack_german_texts_unlisted_or_absent_file_refused() {
    let files = with_messages(ENGLISH_TEXTS, Some(GERMAN_TEXTS));
    assert!(matches!(
        refused(&unlisted(files.clone(), GERMAN), GERMAN),
        Cause::Unlisted
    ));
    assert!(matches!(
        refused(&unlisted(files.clone(), MESSAGES), MESSAGES),
        Cause::Unlisted
    ));
    let mut absent = files.clone();
    absent.retain(|(path, _)| path != GERMAN);
    assert!(matches!(refused(&absent, GERMAN), Cause::Missing));
    let mut named_only = files;
    let manifest = &mut named_only.last_mut().expect("the manifest is last").1;
    *manifest = manifest
        .lines()
        .filter(|line| !line.contains(&format!("path=\"{GERMAN}\"")))
        .collect::<Vec<_>>()
        .join("\n");
    named_only.retain(|(path, _)| path != GERMAN);
    assert!(matches!(refused(&named_only, GERMAN), Cause::Missing));
}

#[test]
fn pack_german_texts_malformed_refused() {
    let entry = |attributes: &str, text: &str| {
        format!("<messages><message {attributes}>{text}</message></messages>")
    };
    let cases = [
        ("not well-formed", "<messages>".to_owned()),
        ("wrong root", "<texts/>".to_owned()),
        ("text", "<messages>x</messages>".to_owned()),
        (
            "unknown element",
            "<messages><other/></messages>".to_owned(),
        ),
        ("unknown attribute", entry(r#"text="A" x="y""#, "B")),
        ("no text attribute", entry(r#"rule="R""#, "B")),
        ("empty text", entry(r#"text=" ""#, "B")),
        ("child element", entry(r#"text="A""#, "<b/>")),
        ("lone brace", entry(r#"text="A {""#, "B")),
        ("lone closing brace", entry(r#"text="A""#, "B }")),
        ("placeholder zero", entry(r#"text="A {0}""#, "B")),
        (
            "placeholder number beyond any value",
            entry(r#"text="A {99999999999}""#, "B"),
        ),
        (
            "translation placeholder number beyond any value",
            entry(r#"text="A {1}""#, "B {18446744073709551615}"),
        ),
        (
            "placeholder the text lacks",
            entry(r#"text="A {1}""#, "B {2}"),
        ),
        ("none in the text", entry(r#"text="A""#, "B {1}")),
        (
            "repeated entry",
            format!(
                "<messages>{0}{0}</messages>",
                "<message text=\"A\">B</message>"
            ),
        ),
    ];
    for (what, body) in cases {
        let cause = refused(&with_messages(ENGLISH_TEXTS, Some(&body)), GERMAN);
        assert!(
            matches!(cause, Cause::Content { .. } | Cause::Xml(_)),
            "{what}: {cause:?}"
        );
    }
    let twice = r#"<messages><message rule="R" text="A">B</message><message rule="Q" text="A">B</message><message text="A">B</message></messages>"#;
    load(&with_messages(ENGLISH_TEXTS, Some(twice))).expect("one text under three keys loads");
}

#[test]
fn embedded_messages_are_read_as_templates() {
    for name in [EN16931, XRECHNUNG, FACTURX] {
        let bytes = content(pack_named(name), MESSAGES);
        let messages = Messages::read(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(messages.entries().len() > 1_000, "{name}");
        let held = String::from_utf8_lossy(bytes);
        assert_eq!(held.matches("<message ").count(), messages.entries().len());
        assert!(
            messages
                .entries()
                .iter()
                .all(|m| m.translation.render(&[]).is_empty()),
            "{name}"
        );
    }
}

/// The text of the assertion `rule` of a compiled stylesheet as the stylesheet holds it.
fn assertion_text(stylesheet: &str, rule: &str) -> String {
    let marker = format!(">{rule}</xsl:attribute>");
    let after = &stylesheet[stylesheet
        .find(&marker)
        .expect("the rule is in the stylesheet")..];
    let start = after.find("<svrl:text>").expect("a text") + "<svrl:text>".len();
    let inner = &after[start..start + after[start..].find("</svrl:text>").expect("closed")];
    let wrapped = format!("<text>{inner}</text>");
    let document = notar_xml::parse(wrapped.as_bytes(), &notar_xml::Options::default())
        .expect("the text is well-formed");
    document.string_value(document.root()).into_owned()
}

#[test]
fn embedded_message_matches_a_text_with_no_break_spaces() {
    let pack = pack_named(FACTURX);
    let stylesheet = std::str::from_utf8(content(
        pack,
        "Schema/4_Factur-X_1.09.2_EXTENDED/_XSLT_EXTENDED/FACTUR-X_EXTENDED.xslt",
    ))
    .expect("UTF-8");
    let messages = Messages::read(content(pack, MESSAGES)).expect("reads");
    for rule in ["BR-FXEXT-E-08ini", "BR-FXEXT-S-09b"] {
        let evaluated = assertion_text(stylesheet, rule);
        assert!(evaluated.contains('\u{a0}'), "{rule}");
        let found = messages
            .entries()
            .iter()
            .filter(|m| m.rule.as_deref() == Some(rule))
            .filter(|m| m.english.captures(&evaluated).is_some())
            .count();
        assert_eq!(found, 1, "{rule}: the template of its evaluated text");
    }
}

/// The rules of the findings the engine itself raises; no pack holds their texts.
const OWN_RULES: [&str; 6] = [
    "XML-DOCTYPE",
    "XML-WELL-FORMED",
    "PROCESSING_ERROR",
    "PACK-EXPIRED",
    "XSD-SKIPPED",
    "XSD-TRUNCATED",
];

/// The (rule, English template) of a catalogue entry; the rule is absent for an assertion
/// without an ID.
type Key = (Option<String>, Template);

/// Whether `key` belongs to a French-source rule: its source text is neither German nor English, so
/// the catalogues hold both a German and an English text for it.
fn french_source(key: &Key) -> bool {
    key.0
        .as_deref()
        .is_some_and(|rule| rule.starts_with("BR-FR-"))
}

/// `rule: problem` for each key held by both catalogues that is not French-source, and for each
/// French-source key held by one catalogue only.
fn catalogue_overlap(german: &HashSet<Key>, english: &HashSet<Key>) -> Vec<String> {
    let mut problems: Vec<String> = german
        .union(english)
        .filter_map(|key| {
            let both = german.contains(key) && english.contains(key);
            let rule = key.0.as_deref().unwrap_or("-");
            match (both, french_source(key)) {
                (true, false) => Some(format!("{rule}: in both catalogues")),
                (false, true) => Some(format!("{rule}: in one catalogue only")),
                _ => None,
            }
        })
        .collect();
    problems.sort();
    problems
}

fn keys_of(messages: &Messages) -> Vec<Key> {
    let entry = |m: &notar_rules::Message| (m.rule.clone(), m.english.clone());
    messages.entries().iter().map(entry).collect()
}

/// The keys of `keys` that `covered` does not hold.
fn uncovered<'a>(keys: &'a [Key], covered: &HashSet<Key>) -> Vec<&'a Key> {
    keys.iter().filter(|key| !covered.contains(*key)).collect()
}

/// How a report names `key`: its rule, or for a key without one its template.
fn key_line(key: &Key) -> String {
    match &key.0 {
        Some(rule) => rule.clone(),
        None => {
            let holes: Vec<String> = (1..=256).map(|n| format!("{{{n}}}")).collect();
            key.1.render(&holes)
        }
    }
}

/// The keys of a pack's `messages.xml` and of its `messages-de.xml` when it has one.
fn catalogue_keys(files: &[(&str, &[u8])], pack: &str) -> (Vec<Key>, HashSet<Key>) {
    let held = |path: &str| {
        files
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| *bytes)
    };
    let read = |bytes: &[u8]| Messages::read(bytes).unwrap_or_else(|e| panic!("{pack}: {e}"));
    let english = held(MESSAGES).unwrap_or_else(|| panic!("{pack}: no {MESSAGES}"));
    let german = held(GERMAN).map(|bytes| keys_of(&read(bytes)));
    (
        keys_of(&read(english)),
        german.into_iter().flatten().collect(),
    )
}

/// The keys and the own-language keys of every embedded pack and, when `corpus` is given, of every
/// pack file below it, each under the pack's name.
#[cfg(feature = "loader")]
fn pack_catalogues(corpus: Option<&std::path::Path>) -> Vec<(String, Vec<Key>, HashSet<Key>)> {
    let mut packs: Vec<(String, Vec<Key>, HashSet<Key>)> = embedded()
        .iter()
        .map(|pack| {
            let (keys, own) = catalogue_keys(pack.files, pack.name);
            (pack.name.to_owned(), keys, own)
        })
        .collect();
    if let Some(corpus) = corpus {
        for path in pack_paths(corpus) {
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let (keys, own) =
                catalogue_keys(&pack_file_entries(&bytes), &path.display().to_string());
            packs.push((path.display().to_string(), keys, own));
        }
    }
    packs
}

/// The pack files below `corpus`, sorted.
#[cfg(feature = "loader")]
fn pack_paths(corpus: &std::path::Path) -> Vec<std::path::PathBuf> {
    let directory = corpus.join("packs");
    let listing =
        std::fs::read_dir(&directory).unwrap_or_else(|e| panic!("{}: {e}", directory.display()));
    let mut paths: Vec<_> = listing
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "pack"))
        .collect();
    paths.sort();
    paths
}

/// The own German catalogue of each pack file below `corpus` that carries one, under the file's path.
#[cfg(feature = "loader")]
fn pack_german(corpus: &std::path::Path) -> Vec<(String, Messages)> {
    let mut found = Vec::new();
    for path in pack_paths(corpus) {
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let entries = pack_file_entries(&bytes);
        if let Some((_, german)) = entries.iter().find(|(name, _)| *name == GERMAN) {
            let messages = Messages::read(german)
                .unwrap_or_else(|e| panic!("{}: {GERMAN}: {e}", path.display()));
            found.push((path.display().to_string(), messages));
        }
    }
    found
}

#[cfg(feature = "loader")]
#[test]
fn message_catalogue_covers_every_rule() {
    let built = |language| {
        let messages = Messages::built(language).unwrap_or_else(|| panic!("{language:?} is built"));
        keys_of(&messages).into_iter().collect::<HashSet<Key>>()
    };
    let (german, english) = (built(Language::German), built(Language::English));
    let corpus = corpus_root();
    let packs = pack_catalogues(corpus.as_deref());

    let covered = |own: &HashSet<Key>| -> HashSet<Key> {
        german.iter().chain(own).chain(&english).cloned().collect()
    };
    let mut gaps = BTreeSet::new();
    let mut one_sided = BTreeSet::new();
    for (name, keys, own) in &packs {
        for key in uncovered(keys, &covered(own)) {
            gaps.insert(format!("{}\t{name}", key_line(key)));
        }
        for key in keys {
            if french_source(key) && !(german.contains(key) && english.contains(key)) {
                one_sided.insert(format!("{}\t{name}", key_line(key)));
            }
        }
    }
    assert!(
        gaps.is_empty(),
        "{} keys have no German, own or English text (rule or text, pack):\n{}",
        gaps.len(),
        gaps.iter().cloned().collect::<Vec<_>>().join("\n")
    );
    assert!(
        one_sided.is_empty(),
        "{} French-source keys lack a German or an English text (rule or text, pack):\n{}",
        one_sided.len(),
        one_sided.iter().cloned().collect::<Vec<_>>().join("\n")
    );
    if corpus.is_some() {
        let held: HashSet<Key> = packs
            .iter()
            .flat_map(|(_, keys, _)| keys)
            .cloned()
            .collect();
        for (language, catalogue) in [("German", &german), ("English", &english)] {
            let entries: Vec<Key> = catalogue.iter().cloned().collect();
            let stale = stale_entries(&entries, &held);
            assert!(
                stale.is_empty(),
                "{language} entries that no pack holds: {stale:?}"
            );
        }
    }
}

/// Whether the pack (an embedded name or a pack file path) is an EN 16931 or XRechnung one.
#[cfg(feature = "loader")]
fn is_en16931_or_xrechnung(pack: &str) -> bool {
    let file = pack.rsplit('/').next().expect("a name");
    file.starts_with("en16931") || file.starts_with("xrechnung")
}

/// `key<TAB>pack` for each key of an EN 16931 or XRechnung pack that neither a catalogue in `held`
/// nor the pack's own German file holds; other packs are not looked at.
#[cfg(feature = "loader")]
fn family_gaps(packs: &[(String, Vec<Key>, HashSet<Key>)], held: &HashSet<Key>) -> Vec<String> {
    let mut gaps = BTreeSet::new();
    for (pack, keys, own) in packs
        .iter()
        .filter(|(pack, ..)| is_en16931_or_xrechnung(pack))
    {
        for key in keys {
            if !(held.contains(key) || own.contains(key)) {
                gaps.insert(format!("{}\t{pack}", key_line(key)));
            }
        }
    }
    gaps.into_iter().collect()
}

#[cfg(feature = "loader")]
#[test]
fn german_texts_cover_en16931_and_xrechnung() {
    let key = |rule: &str| -> Key {
        (
            Some(rule.to_owned()),
            Template::parse("A").expect("a template"),
        )
    };
    let (in_catalogue, in_own, in_neither) = (key("R-HELD"), key("R-OWN"), key("R-FREE"));
    let pack = |name: &str| {
        (
            name.to_owned(),
            vec![in_catalogue.clone(), in_own.clone(), in_neither.clone()],
            HashSet::from([in_own.clone()]),
        )
    };
    let inline = family_gaps(
        &[pack("xrechnung-x"), pack("facturx-x")],
        &HashSet::from([in_catalogue.clone()]),
    );
    assert_eq!(inline, ["R-FREE\txrechnung-x"]);

    let built = |language| {
        let messages = Messages::built(language).unwrap_or_else(|| panic!("{language:?} is built"));
        keys_of(&messages)
    };
    let held: HashSet<Key> = built(Language::German)
        .into_iter()
        .chain(built(Language::English))
        .collect();
    let packs = pack_catalogues(corpus_root().as_deref());
    assert!(
        packs.iter().any(|(pack, ..)| is_en16931_or_xrechnung(pack)),
        "no EN 16931 or XRechnung pack"
    );
    let gaps = family_gaps(&packs, &held);
    assert!(
        gaps.is_empty(),
        "{} keys of the EN 16931 and XRechnung packs have no text (rule or text, pack):\n{}",
        gaps.len(),
        gaps.join("\n")
    );
}

/// The entries of `entries` that no pack holds, as `rule: template`; the engine's own rules are
/// held by no pack and never stale.
fn stale_entries(entries: &[Key], held: &HashSet<Key>) -> Vec<String> {
    let own = |key: &&Key| {
        key.0
            .as_deref()
            .is_some_and(|rule| OWN_RULES.contains(&rule))
    };
    let mut stale: Vec<String> = entries
        .iter()
        .filter(|key| !own(key) && !held.contains(*key))
        .map(|key| format!("{}: {}", key.0.as_deref().unwrap_or("-"), shown(&key.1)))
        .collect();
    stale.sort();
    stale
}

/// A template with its placeholders written `{n}`.
fn shown(template: &Template) -> String {
    let holes: Vec<String> = (1..=256).map(|n| format!("{{{n}}}")).collect();
    template.render(&holes)
}

/// The words of `text`: runs of letters, digits and hyphens.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-'))
}

/// The business term and group IDs `text` names (`BT-24`, `BG-DEX-01`).
fn term_ids(text: &str) -> impl Iterator<Item = &str> {
    words(text)
        .filter(|word| word.starts_with("BT-") || word.starts_with("BG-"))
        .map(|word| word.trim_end_matches('-'))
}

/// What a translation of `text` keeps: the term IDs, the placeholders `{n}` and the double-quoted
/// tokens without white space (a code or an element name).
fn references(text: &str) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = term_ids(text).map(str::to_owned).collect();
    for (at, _) in text.match_indices('{') {
        let rest = &text[at + 1..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with('}') {
            found.insert(format!("{{{}}}", &rest[..digits]));
        }
    }
    // The value of a `select="."` attribute is part of a literal element, not a code.
    let parts: Vec<&str> = text.split('"').collect();
    for (at, pair) in parts[1..].chunks(2).enumerate() {
        let [inside, _after] = pair else { break };
        let attribute = parts[at * 2].ends_with("select=");
        if !inside.is_empty() && !inside.contains(char::is_whitespace) && !attribute {
            found.insert(format!("\"{inside}\""));
        }
    }
    found
}

/// What `translation` of `english` lacks: the `[ID]` prefix and each reference.
fn reference_gaps(english: &str, translation: &str) -> Vec<String> {
    let mut gaps = Vec::new();
    if english.starts_with('[')
        && let Some(end) = english.find(']')
        && !translation.starts_with(&english[..=end])
    {
        gaps.push(english[..=end].to_owned());
    }
    let held = references(translation);
    gaps.extend(
        references(english)
            .into_iter()
            .filter(|r| !held.contains(r)),
    );
    gaps
}

/// `rule: token` for each reference a translation of `messages` drops.
fn catalogue_gaps(messages: &Messages) -> Vec<String> {
    let mut gaps = Vec::new();
    for message in messages.entries() {
        let rule = message.rule.as_deref().unwrap_or("-");
        let (english, translation) = (shown(&message.english), shown(&message.translation));
        for gap in reference_gaps(&english, &translation) {
            gaps.push(format!("{rule}: {gap}"));
        }
    }
    gaps
}

fn inline_catalogue(rule: &str, english: &str, translation: &str) -> Messages {
    let english = english
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;");
    let xml = format!(
        r#"<messages><message rule="{rule}" text="{english}">{translation}</message></messages>"#
    );
    Messages::read(xml.as_bytes()).expect("the inline catalogue reads")
}

#[test]
fn german_texts_keep_references() {
    let german = Messages::built(Language::German).expect("German is built");
    assert_eq!(catalogue_gaps(&german), Vec::<String>::new());

    let gaps = |english: &str, translation: &str| {
        catalogue_gaps(&inline_catalogue("R-1", english, translation))
    };
    let element = r#"[R-1] Amount <value-of select="."/> of "SKONTO" (BT-24)"#;
    assert!(
        gaps(element, r#"[R-1] Betrag von "SKONTO" (BT-24)"#).is_empty(),
        "the value of a select attribute is free"
    );
    assert_eq!(
        gaps(element, "[R-1] Betrag von Skonto (BT-24)"),
        [r#"R-1: "SKONTO""#]
    );
    let english = r#"[R-1] Value {1} of Seller (BT-24) is not in {2}, use "SKONTO" or "Payment terms" (BG-16)"#;
    assert!(
        gaps(
            english,
            r#"[R-1] Wert {1} des Verkäufers (BT-24) fehlt in {2}, nutze "SKONTO" oder "Zahlungsbedingungen" (BG-16)"#
        )
        .is_empty(),
        "a space-free quoted token and the references are kept; a quoted phrase is free"
    );
    let dropped = [
        ("{2}", r#"[R-1] Wert {1} (BT-24) "SKONTO" (BG-16)"#),
        ("BT-24", r#"[R-1] Wert {1} {2} "SKONTO" (BG-16)"#),
        ("BG-16", r#"[R-1] Wert {1} {2} "SKONTO" (BT-24)"#),
        ("\"SKONTO\"", "[R-1] Wert {1} {2} Skonto (BT-24) (BG-16)"),
        ("[R-1]", r#"Wert {1} {2} "SKONTO" (BT-24) (BG-16)"#),
    ];
    for (token, translation) in dropped {
        assert_eq!(gaps(english, translation), [format!("R-1: {token}")]);
    }
}

#[test]
fn german_source_texts_are_kept() {
    let german = Messages::built(Language::German).expect("German is built");
    let english = Messages::built(Language::English).expect("English is built");
    let keys = |messages: &Messages| -> HashSet<Key> { keys_of(messages).into_iter().collect() };
    assert_eq!(
        catalogue_overlap(&keys(&german), &keys(&english)),
        Vec::<String>::new()
    );
    assert_eq!(catalogue_gaps(&english), Vec::<String>::new());
    for message in english.entries() {
        assert_ne!(
            message.english, message.translation,
            "{:?}: the English entry repeats the German text",
            message.rule
        );
    }

    let own = |rule: &str| {
        (
            Some(rule.to_owned()),
            Template::parse("A").expect("a template"),
        )
    };
    let held: HashSet<Key> = [own("R-1")].into();
    let entries = [own("R-1"), own("R-2"), own("XML-DOCTYPE")];
    assert_eq!(stale_entries(&entries, &held), ["R-2: A"]);

    let rules = |rules: &[&str]| -> HashSet<Key> { rules.iter().map(|rule| own(rule)).collect() };
    assert_eq!(
        catalogue_overlap(&rules(&["R-1"]), &rules(&["R-1"])),
        ["R-1: in both catalogues"]
    );
    assert!(catalogue_overlap(&rules(&["BR-FR-1"]), &rules(&["BR-FR-1"])).is_empty());
    assert_eq!(
        catalogue_overlap(&rules(&["BR-FR-1"]), &rules(&[])),
        ["BR-FR-1: in one catalogue only"]
    );
    assert_eq!(
        catalogue_overlap(&rules(&[]), &rules(&["BR-FR-1"])),
        ["BR-FR-1: in one catalogue only"]
    );
    assert!(catalogue_overlap(&rules(&["R-1"]), &rules(&["R-2"])).is_empty());
}

/// The glossary lines `KEY<TAB>German`, by key; the file is sorted and splits on line feeds only.
fn glossary(file: &'static str, name: &str) -> BTreeMap<&'static str, &'static str> {
    let mut lines: Vec<&str> = file.split('\n').collect();
    assert_eq!(lines.pop(), Some(""), "{name} ends with a line feed");
    assert!(
        lines.windows(2).all(|pair| pair[0] < pair[1]),
        "{name} is not sorted, or repeats a line"
    );
    let mut by_key = BTreeMap::new();
    for line in lines {
        let (key, german) = line
            .split_once('\t')
            .unwrap_or_else(|| panic!("{name}: no tab in {line:?}"));
        assert!(
            !key.is_empty() && !german.is_empty() && !german.contains('\t'),
            "{name}: {line:?}"
        );
        assert!(
            german == german.trim_matches(' '),
            "{name}: white space around {german:?}"
        );
        assert!(by_key.insert(key, german).is_none(), "{name}: {key} twice");
    }
    by_key
}

/// `rule: problem` for each term of `messages` the glossary does not name or a translation does
/// not call by the glossary's name, or counts as "Anzahl <name>" (a name is singular).
fn glossary_gaps(messages: &Messages, glossary: &BTreeMap<&str, &str>) -> Vec<String> {
    let mut gaps = Vec::new();
    for message in messages.entries() {
        let rule = message.rule.as_deref().unwrap_or("-");
        let (english, translation) = (shown(&message.english), shown(&message.translation));
        for id in term_ids(&english) {
            if !glossary.contains_key(id) {
                gaps.push(format!("{rule}: {id} has no glossary line"));
            }
        }
        for (at, _) in translation.match_indices('(') {
            let rest = &translation[at + 1..];
            let Some((id, _)) = rest.split_once(')') else {
                continue;
            };
            if term_ids(id).next() != Some(id) {
                continue;
            }
            match glossary.get(id) {
                None => gaps.push(format!("{rule}: {id} has no glossary line")),
                Some(name) if !translation[..at].ends_with(&format!("{name} ")) => {
                    gaps.push(format!("{rule}: ({id}) is not preceded by {name:?}"));
                }
                Some(name) if translation[..at].ends_with(&format!("Anzahl {name} ")) => {
                    gaps.push(format!(
                        "{rule}: \"Anzahl {name}\" ({id}) needs \"Anzahl der Elemente {name}\""
                    ));
                }
                Some(_) => {}
            }
        }
    }
    gaps
}

#[cfg(feature = "loader")]
#[test]
fn german_texts_follow_glossary() {
    let names = glossary(
        include_str!("../messages/glossary-de.txt"),
        "glossary-de.txt",
    );
    let german = Messages::built(Language::German).expect("German is built");
    assert_eq!(glossary_gaps(&german, &names), Vec::<String>::new());

    // Every term an English template of the EN 16931 and XRechnung packs names has a name; the
    // German-source texts are German already.
    let english = Messages::built(Language::English).expect("English is built");
    let own: HashSet<Key> = keys_of(&english).into_iter().collect();
    let corpus = corpus_root();
    if let Some(corpus) = &corpus {
        for (pack, own) in pack_german(corpus) {
            assert_eq!(glossary_gaps(&own, &names), Vec::<String>::new(), "{pack}");
            assert_eq!(catalogue_gaps(&own), Vec::<String>::new(), "{pack}");
        }
    }
    for (pack, keys, _) in pack_catalogues(corpus.as_deref()) {
        if !is_en16931_or_xrechnung(&pack) {
            continue;
        }
        let missing: BTreeSet<String> = keys
            .iter()
            .filter(|key| !own.contains(*key))
            .flat_map(|key| {
                let text = key.1.render(&[]);
                term_ids(&text).map(str::to_owned).collect::<Vec<_>>()
            })
            .filter(|id| !names.contains_key(id.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "{pack}: terms without a glossary line: {missing:?}"
        );
    }
}

#[test]
fn german_texts_follow_glossary_by_the_check() {
    let names = BTreeMap::from([("BT-27", "Name des Verkäufers"), ("BG-5", "Postanschrift")]);
    let one = inline_catalogue(
        "R-1",
        "[R-1] The Seller name (BT-27) is wrong",
        "[R-1] Der Name des Verkäufers (BT-27) ist falsch",
    );
    assert!(glossary_gaps(&one, &names).is_empty());

    let two = inline_catalogue(
        "R-2",
        "[R-2] The Seller name (BT-27) is wrong",
        "[R-2] Der Verkäufername (BT-27) ist falsch",
    );
    assert_eq!(
        glossary_gaps(&two, &names),
        [r#"R-2: (BT-27) is not preceded by "Name des Verkäufers""#]
    );
    let unnamed = inline_catalogue(
        "R-3",
        "[R-3] The Buyer name (BT-44) is wrong",
        "[R-3] Der Name des Käufers (BT-44) ist falsch",
    );
    assert_eq!(
        glossary_gaps(&unnamed, &names),
        [
            "R-3: BT-44 has no glossary line",
            "R-3: BT-44 has no glossary line"
        ]
    );

    // A glossary name is singular: a count of its elements is "Anzahl der Elemente <name>".
    let bare = inline_catalogue(
        "R-4",
        "[R-4] Number of Seller names (BT-27) is wrong",
        "[R-4] Anzahl Name des Verkäufers (BT-27) ist falsch",
    );
    assert_eq!(
        glossary_gaps(&bare, &names),
        [
            r#"R-4: "Anzahl Name des Verkäufers" (BT-27) needs "Anzahl der Elemente Name des Verkäufers""#
        ]
    );
    let counted = inline_catalogue(
        "R-5",
        "[R-5] Number of Seller names (BT-27) is wrong",
        "[R-5] Anzahl der Elemente Name des Verkäufers (BT-27) ist falsch",
    );
    assert!(glossary_gaps(&counted, &names).is_empty());
}

#[test]
fn message_catalogue_compares_whole_templates() {
    let key = |rule: Option<&str>, text: &str| -> Key {
        (
            rule.map(str::to_owned),
            Template::parse(text).expect("a template"),
        )
    };
    let held = |keys: &[Key]| -> HashSet<Key> { keys.iter().cloned().collect() };

    let keys = [key(Some("R"), "a\u{a0}b")];
    assert_eq!(uncovered(&keys, &held(&[key(Some("R"), "a b")])).len(), 1);
    assert!(uncovered(&keys, &held(&[key(Some("R"), "a\u{a0}b")])).is_empty());

    let keys = [key(None, "a\u{a0}b"), key(None, "a b")];
    let open = uncovered(&keys, &held(&[key(None, "a\u{a0}b")]));
    assert_eq!(
        open,
        [&key(None, "a b")],
        "a held text covers that text only"
    );
    assert_eq!(key_line(&keys[0]), "a\u{a0}b");
}

/// The rules whose body shows the literal element `<value-of`.
fn literal_value_of(messages: &Messages) -> Vec<String> {
    messages
        .entries()
        .iter()
        .filter(|message| shown(&message.translation).contains("<value-of"))
        .map(|message| message.rule.clone().unwrap_or_default())
        .collect()
}

#[test]
fn message_catalogue_has_no_literal_value_of() {
    for language in [Language::German, Language::English] {
        let messages = Messages::built(language).expect("the catalogue is built");
        assert_eq!(literal_value_of(&messages), Vec::<String>::new());

        for rule in [
            "BR-FR-DEC-01_BT-92_BT-99",
            "BR-FR-DEC-01_BT-93_BT-100",
            "BR-FR-DEC-01_BT-106",
            "BR-FR-DEC-01_BT-107",
            "BR-FR-DEC-01_BT-108",
            "BR-FR-DEC-01_BT-109",
            "BR-FR-DEC-01_BT-110",
            "BR-FR-DEC-01_BT-111",
        ] {
            let entry = messages
                .entries()
                .iter()
                .find(|message| message.rule.as_deref() == Some(rule))
                .unwrap_or_else(|| panic!("{rule}: no entry"));
            let text = shown(&entry.english);
            assert!(
                text.contains("<value-of"),
                "{rule}: the key keeps the French text"
            );
            let shown_text = messages
                .translate(Some(rule), &text)
                .unwrap_or_else(|| panic!("{rule}: the key does not translate"));
            assert!(!shown_text.contains("<value-of"), "{rule}: {shown_text}");
        }
    }

    let literal = inline_catalogue(
        "R-1",
        "[R-1] Amount",
        r#"[R-1] Amount &lt;value-of select="."/&gt;"#,
    );
    assert_eq!(literal_value_of(&literal), ["R-1"]);
}

/// The refusal of `files` as an engine gap in `file`: where, and the construct.
fn unsupported(files: &Files, file: &str) -> (Option<Position>, String) {
    match refused(files, file) {
        Cause::Unsupported {
            position,
            construct,
        } => (position, construct),
        other => panic!("{file}: not an unsupported construct: {other:?}"),
    }
}

#[test]
fn unsupported_construct_is_named() {
    // The first gap of a stylesheet is the one named, with its position.
    let files = changed(
        "xsl/s.xsl",
        "<xsl:template",
        "<xsl:key name=\"k\" match=\"c\" use=\".\"/>\n<xsl:key name=\"l\" match=\"c\" use=\".\"/>\n<xsl:template",
    );
    let (position, construct) = unsupported(&files, "xsl/s.xsl");
    assert_eq!(construct, "xsl:key");
    let position = position.expect("a position");
    assert_eq!(position.line, 2);
    let message = load(&files).expect_err("refused").to_string();
    let Position { line, column } = position;
    assert_eq!(
        message,
        format!("xsl/s.xsl: {line}:{column}: xsl:key is not supported")
    );

    let call = "{document('../codes/list.xml')/codes/c}";
    let files = changed("xsl/s.xsl", call, "{no-such-function()}");
    let (_, construct) = unsupported(&files, "xsl/s.xsl");
    assert_eq!(
        construct,
        "Q{http://www.w3.org/2005/xpath-functions}no-such-function#0"
    );

    let files = changed("xsl/s.xsl", call, "{(1 ! 2)}");
    let (_, construct) = unsupported(&files, "xsl/s.xsl");
    assert!(construct.contains("simple map"), "{construct}");

    let files = changed(
        "scenarios.xml",
        "<match>/r</match>",
        "<match>map { 'a': 1 }</match>",
    );
    let (position, construct) = unsupported(&files, "scenarios.xml");
    assert!(construct.contains("map constructor"), "{construct}");
    assert!(position.is_some());
    let message = load(&files).expect_err("refused").to_string();
    assert!(
        message.contains("map constructor is not supported"),
        "{message}"
    );

    // Refusals that are no engine gap keep their kinds.
    let attribute = "<o v=\"{document('../codes/list.xml')/codes/c}\"/>";
    let files = changed("xsl/s.xsl", attribute, "<xsl:if/>");
    assert!(matches!(refused(&files, "xsl/s.xsl"), Cause::Compile(_)));
    let files = changed("xsl/s.xsl", call, "{x:nope()}\" xmlns:x=\"urn:x");
    assert!(matches!(refused(&files, "xsl/s.xsl"), Cause::Compile(_)));
    let files = changed("scenarios.xml", "<match>/r</match>", "<match>/x:r</match>");
    let Cause::Content { message, .. } = refused(&files, "scenarios.xml") else {
        panic!("an unbound prefix is not an engine gap");
    };
    assert!(message.contains("XPST0081"), "{message}");
}

const SCHEMATRON: &str = "http://purl.oclc.org/dsdl/schematron";

/// A Schematron source holding `body`.
fn source(body: &str) -> String {
    format!(r#"<schema xmlns="{SCHEMATRON}" queryBinding="xslt2">{body}</schema>"#)
}

const RULES: &str =
    r#"<pattern id="p"><rule context="r"><assert test="@a">a</assert></rule></pattern>"#;

/// `files` with the file `path` added and listed.
fn added(mut files: Files, path: &str, content: &str) -> Files {
    let (name, manifest) = files.pop().expect("the manifest is last");
    let digest = sha256_hex(content.as_bytes());
    let line = format!("<file path=\"{path}\" sha256=\"{digest}\"/>\n</pack>");
    files.push((path.to_owned(), content.to_owned()));
    files.push((name, manifest.replace("</pack>", &line)));
    files
}

/// The fixture with the Schematron source `content` at `xsl/s.xsl`.
fn with_source(content: &str) -> Files {
    changed("xsl/s.xsl", STYLESHEET, content)
}

#[test]
fn sch_resource_root_element_picks_the_route() {
    let pack = load(&fixture()).expect("loads");
    assert!(pack.stylesheet("xsl/s.xsl").is_some());
    assert!(pack.schematron("xsl/s.xsl").is_none());

    // The source sits at `xsl/s.xsl`: its root element, not its name, makes it a schema.
    let pack = load(&with_source(&source(RULES))).expect("a Schematron source loads");
    assert!(pack.schematron("xsl/s.xsl").is_some());
    assert!(pack.stylesheet("xsl/s.xsl").is_none());
    assert!(!pack.reads_clock());

    // A second scenario names a source and the stylesheet; each is held as its own kind.
    let second = r#"<scenario><name>two</name><match>/q</match>
<validateWithXmlSchema><resource><name>schema</name><location>xsd/s.xsd</location></resource></validateWithXmlSchema>
<validateWithSchematron><resource><name>rules</name><location>sch/rules.sch</location></resource></validateWithSchematron>
<validateWithSchematron><resource><name>more</name><location>xsl/s.xsl</location></resource></validateWithSchematron>
<createReport><resource><name>report</name><location>xsl/report.xsl</location></resource></createReport>
</scenario>
<noScenarioReport>"#;
    let files = changed("scenarios.xml", "<noScenarioReport>", second);
    let files = added(files, "sch/rules.sch", &source(RULES));
    let pack = load(&files).expect("both kinds load");
    assert!(pack.schematron("sch/rules.sch").is_some());
    assert!(pack.stylesheet("xsl/s.xsl").is_some());
    assert!(pack.stylesheet("sch/rules.sch").is_none());
    assert!(pack.schematron("xsl/s.xsl").is_none());
}

#[test]
fn sch_resource_reads_the_clock() {
    let rules = r#"<pattern id="p"><rule context="r"><assert test="current-date() gt xs:date('2000-01-01')">a</assert></rule></pattern>"#;
    let pack = load(&with_source(&source(rules))).expect("loads");
    assert!(pack.reads_clock());
}

#[test]
fn sch_resource_construct_outside_the_engine_is_named() {
    let files = with_source(&source(r#"<pattern id="p"><foo/></pattern>"#));
    let (position, construct) = unsupported(&files, "xsl/s.xsl");
    assert_eq!(construct, "foo");
    assert!(position.is_some());

    let rules = r#"<pattern id="p"><rule context="r"><assert test="no-such-function()">a</assert></rule></pattern>"#;
    let (_, construct) = unsupported(&with_source(&source(rules)), "xsl/s.xsl");
    assert_eq!(
        construct,
        "Q{http://www.w3.org/2005/xpath-functions}no-such-function#0"
    );
}

#[test]
fn sch_resource_includes_stay_in_the_pack() {
    let including = |href: &str| source(&format!(r#"<include href="{href}"/>{RULES}"#));
    let content = |files: &Files| match refused(files, "xsl/s.xsl") {
        Cause::Content { message, .. } => message,
        other => panic!("not a content refusal: {other:?}"),
    };
    // A path above the pack root, and one that names no file of the pack.
    for href in [
        "../../outside.sch",
        "../codes/none.sch",
        "/etc/hosts",
        "file:x.sch",
    ] {
        let message = content(&with_source(&including(href)));
        assert!(message.contains(href), "{message}");
    }

    // A file of the pack is included, resolved against the including file.
    let part = format!(r#"<pattern xmlns="{SCHEMATRON}" id="q"/>"#);
    let files = added(with_source(&including("part.sch")), "xsl/part.sch", &part);
    load(&files).expect("an include of a pack file loads");
    let files = added(
        with_source(&including("../in/part.sch")),
        "in/part.sch",
        &part,
    );
    load(&files).expect("an include through `..` loads");

    // A fault in an included file is named with that file.
    let broken = format!(r#"<pattern xmlns="{SCHEMATRON}" id="q"><foo/></pattern>"#);
    let files = added(with_source(&including("part.sch")), "xsl/part.sch", &broken);
    let (_, construct) = unsupported(&files, "xsl/part.sch");
    assert_eq!(construct, "foo");
}

#[cfg(feature = "xsd")]
#[test]
fn unsupported_construct_is_named_in_schema() {
    let include = "<xs:include schemaLocation=\"inc.xsd\"/>";
    let files = changed(
        "xsd/s.xsd",
        include,
        "<xs:redefine schemaLocation=\"inc.xsd\"/>",
    );
    let (position, construct) = unsupported(&files, "xsd/s.xsd");
    assert_eq!(construct, "xs:redefine");
    assert!(position.is_some());

    // A constraint the schema breaks is no engine gap.
    let twice = "<xs:element name=\"a\"/><xs:element name=\"a\"/>";
    let files = changed("xsd/s.xsd", include, twice);
    let cause = refused(&files, "xsd/s.xsd");
    assert!(matches!(cause, Cause::Content { .. }), "{cause:?}");
}

#[test]
fn checksum_mismatch_names_the_file() {
    load(&fixture()).expect("the untampered fixture loads");
    for (path, from, to) in [
        ("xsl/s.xsl", "<o ", "<p "),
        ("codes/list.xml", "<c>A", "<c>B"),
        ("LICENSES/L.txt", "licence", "Licence"),
        ("xsd/inc.xsd", "<xs:schema", "<xs:schema "),
    ] {
        let files = tampered(path, from, to);
        let cause = refused(&files, path);
        assert!(matches!(cause, Cause::Checksum), "{path}: {cause:?}");
        let message = load(&files).expect_err("refused").to_string();
        assert!(message.starts_with(path), "{message}");
        assert!(message.contains("SHA-256"), "{message}");
        #[cfg(feature = "loader")]
        match Pack::from_pack_file(&pack_file(&files)) {
            Err(Error::Pack { file, cause }) => {
                assert_eq!(file, path);
                assert!(matches!(cause, Cause::Checksum), "{cause:?}");
            }
            other => panic!("{path}: {other:?}"),
        }
    }
    // The manifest is not listed in itself.
    let validity = r#"<validity start="2026-08-31"/>"#;
    let files = changed(
        "manifest.xml",
        validity,
        r#"<validity start="2026-09-01"/>"#,
    );
    load(&files).expect("an edited manifest loads");
}

#[test]
fn manifest_date_parse_checks_the_calendar() {
    for (text, valid) in [
        ("2024-02-29", true),
        ("2000-02-29", true),
        ("2026-12-31", true),
        ("2026-02-29", false),
        ("1900-02-29", false),
        ("2026-02-30", false),
        ("2026-04-31", false),
        ("2026-13-01", false),
        ("2026-00-10", false),
        ("2026-01-00", false),
        ("20260101", false),
        ("2026-1-01", false),
        ("2026-01-01 ", false),
        ("２０２６-01-01", false),
    ] {
        assert_eq!(Date::parse(text).is_some(), valid, "{text}");
    }
    assert_eq!(day("2024-02-29").to_string(), "2024-02-29");
    assert!(day("2026-12-31") < day("2027-01-01"));
    assert!(day("2026-02-28") < day("2026-03-01"));
}

#[test]
fn manifest_impossible_day_is_refused() {
    for (field, from, to) in [
        ("start", r#"start="2026-08-31""#, r#"start="2026-02-30""#),
        (
            "end",
            r#"start="2026-08-31""#,
            r#"start="2026-08-31" end="2027-02-29""#,
        ),
    ] {
        let Cause::Content { message, .. } =
            refused(&changed("manifest.xml", from, to), "manifest.xml")
        else {
            panic!("not a content error");
        };
        assert!(
            message.contains(field) && message.contains("YYYY-MM-DD"),
            "{message}"
        );
    }
}

#[test]
fn manifest_validity_end_before_start() {
    let with_end = |end: &str| {
        let to = format!(r#"<validity start="2026-08-31" end="{end}"/>"#);
        changed("manifest.xml", r#"<validity start="2026-08-31"/>"#, &to)
    };
    let cause = refused(&with_end("2026-08-30"), "manifest.xml");
    let Cause::Content { position, message } = cause else {
        panic!("not a content error");
    };
    assert!(position.is_some());
    for named in ["2026-08-30", "2026-08-31"] {
        assert!(message.contains(named), "{message}");
    }
    load(&with_end("2026-08-31")).expect("an end equal to the start loads");
    load(&with_end("2027-01-31")).expect("a later end loads");
}

/// `entries` in the layout of a pack file, in the order given.
#[cfg(feature = "loader")]
fn container(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = b"notar-pack 1\n".to_vec();
    for (path, content) in entries {
        bytes.extend(u32::try_from(path.len()).expect("short").to_be_bytes());
        bytes.extend(path.as_bytes());
        bytes.extend(u64::try_from(content.len()).expect("short").to_be_bytes());
        bytes.extend(*content);
    }
    bytes
}

/// `entries` with the manifest first and the others in code-point order.
#[cfg(feature = "loader")]
fn in_pack_order<'a>(mut entries: Vec<(&'a str, &'a [u8])>) -> Vec<(&'a str, &'a [u8])> {
    entries.sort_by_key(|(path, _)| (*path != "manifest.xml", *path));
    entries
}

#[cfg(feature = "loader")]
fn pack_file(files: &Files) -> Vec<u8> {
    let entries = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_bytes()))
        .collect();
    container(&in_pack_order(entries))
}

#[cfg(feature = "loader")]
#[test]
fn pack_file_loads_alike() {
    let files = fixture();
    let pack = Pack::from_pack_file(&pack_file(&files)).expect("loads");
    let direct = load(&files).expect("loads");
    assert_eq!(pack.manifest().name, direct.manifest().name);
    let names = |pack: &Pack| -> Vec<String> {
        let scenarios = &pack.scenarios().scenarios;
        scenarios.iter().map(|s| s.name.clone()).collect()
    };
    assert_eq!(names(&pack), names(&direct));
    for found in embedded() {
        let entries = in_pack_order(found.files.to_vec());
        let pack = Pack::from_pack_file(&container(&entries)).expect(found.name);
        assert_eq!(pack.manifest().name, found.name);
    }
}

#[cfg(feature = "loader")]
#[test]
fn pack_file_hostile_input() {
    let named = |bytes: &[u8], fault: &str| match Pack::from_pack_file(bytes) {
        Err(Error::Defective { message, .. }) => {
            assert!(message.contains(fault), "{bytes:?}: {message}");
        }
        other => panic!("{bytes:?}: {other:?}"),
    };
    let magic = b"notar-pack 1\n";
    let after = |tail: &[u8]| [&magic[..], tail].concat();

    named(b"", "not a pack file");
    named(b"notar-pack", "not a pack file");
    named(b"notar-pack 2\n", "not a pack file");
    named(b"PK\x03\x04 and more bytes follow", "not a pack file");
    named(&after(&[]), "the pack file holds no entry");

    // A length beyond the bytes that remain, however large.
    named(&after(&[0, 0, 0, 100, b'a', b'b']), "cut short");
    named(&after(&u32::MAX.to_be_bytes()), "cut short");
    let manifest = |length: u64, content: &[u8]| {
        let mut bytes = after(&12_u32.to_be_bytes());
        bytes.extend(b"manifest.xml");
        bytes.extend(length.to_be_bytes());
        bytes.extend(content);
        bytes
    };
    named(&manifest(100, b"x"), "cut short");
    named(&manifest(u64::MAX, b"x"), "cut short");
    // Cut inside a length field and inside a content.
    named(&after(&[0, 0]), "cut short");
    let head = magic.len() + 4 + 12;
    named(&manifest(0, b"")[..head + 3], "cut short");
    named(&manifest(4, b"<a/>")[..head + 8 + 2], "cut short");

    // A path that is not UTF-8, or not pack-relative.
    let entry = |path: &[u8]| {
        let mut bytes = after(&u32::try_from(path.len()).expect("short").to_be_bytes());
        bytes.extend(path);
        bytes.extend(0_u64.to_be_bytes());
        bytes
    };
    named(&entry(&[0xff, 0xfe]), "not UTF-8");
    for path in ["a/../b", "a//b", "/a", "", ".", "./a", "a/"] {
        named(&entry(path.as_bytes()), "not a pack-relative file path");
    }
    // The first entry is the manifest.
    named(&entry(b"NOTICE"), "NOTICE, not manifest.xml");

    // Every cut of a pack file is refused and never panics.
    let whole = pack_file(&fixture());
    for end in 0..whole.len() {
        assert!(Pack::from_pack_file(&whole[..end]).is_err(), "cut at {end}");
    }
    assert!(Pack::from_pack_file(&whole).is_ok());

    // A path given twice is refused by the pack, as in a list of files.
    let entries: Vec<(&str, &[u8])> = vec![("manifest.xml", b"<pack/>"), ("a", b"1"), ("a", b"2")];
    let Err(Error::Pack { file, cause }) = Pack::from_pack_file(&container(&entries)) else {
        panic!("a path given twice is accepted");
    };
    assert_eq!(file, "a");
    assert_eq!(cause.to_string(), "the file is given twice");
}

#[test]
fn defective_pack_absent_files() {
    // Named by the scenario file, neither listed nor given.
    for path in ["xsl/s.xsl", "xsl/report.xsl", "xsl/default.xsl"] {
        assert!(
            matches!(refused(&dropped(path), path), Cause::Missing),
            "{path}"
        );
    }
    // Listed and not given.
    for path in ["NOTICE", "codes/list.xml", "scenarios.xml"] {
        assert!(matches!(refused(&without(path), path), Cause::Missing));
    }
    assert!(matches!(
        refused(&without("manifest.xml"), "manifest.xml"),
        Cause::Missing
    ));
    // Named by the manifest and not listed.
    for (from, to) in [
        (r#"file="LICENSES/L.txt""#, r#"file="LICENSES/M.txt""#),
        (r#"<notice file="NOTICE"/>"#, r#"<notice file="other"/>"#),
        (r#"file="scenarios.xml""#, r#"file="other.xml""#),
    ] {
        let files = changed("manifest.xml", from, to);
        let named = to.split('"').nth(1).expect("a quoted path");
        assert!(matches!(refused(&files, named), Cause::Missing), "{to}");
    }
}

#[test]
fn defective_pack_unlisted_or_repeated_file() {
    let mut files = fixture();
    files.push(("extra.txt".to_owned(), String::new()));
    assert!(matches!(refused(&files, "extra.txt"), Cause::Unlisted));

    let mut files = fixture();
    files.push(("NOTICE".to_owned(), "another".to_owned()));
    let cause = refused(&files, "NOTICE");
    assert_eq!(cause.to_string(), "the file is given twice");
}

#[test]
fn defective_pack_resource_not_well_formed() {
    let files = changed("xsl/s.xsl", "</xsl:stylesheet>", "");
    assert!(matches!(refused(&files, "xsl/s.xsl"), Cause::Xml(_)));
}

#[test]
fn defective_pack_manifest_content() {
    let short = &HASH[1..];
    let upper = "A".repeat(64);
    let cases: &[(&str, String, &str)] = &[
        // (replaced, replacement, named in the message)
        (HASH, short.to_owned(), "sha256"),
        (HASH, upper, "sha256"),
        ("2026-08-31", "31.08.2026".to_owned(), "date"),
        ("2026-08-31", "2026-13-01".to_owned(), "date"),
        (
            r#"start="2026-08-31""#,
            r#"start="2026-08-31" end="open""#.to_owned(),
            "date",
        ),
        (r#" version="1""#, String::new(), "version"),
        (r#" family="fixture""#, String::new(), "family"),
        (
            r#"<validity start="2026-08-31"/>"#,
            String::new(),
            "validity",
        ),
        (r#"<notice file="NOTICE"/>"#, String::new(), "notice"),
        ("<precompiled/>", String::new(), "precompiled"),
        (
            "<precompiled/>",
            "<precompiled/><extra/>".to_owned(),
            "extra",
        ),
        (r#" version="1""#, r#" version="1" x="y""#.to_owned(), "x"),
        (
            "<precompiled/>",
            "<precompiled>00</precompiled>".to_owned(),
            "precompiled",
        ),
        (
            "<precompiled/>",
            r#"<precompiled form="x"/>"#.to_owned(),
            "precompiled",
        ),
        (r#"origin="published""#, r#"origin="own""#.to_owned(), "own"),
        (r#" kind="data""#, r#" kind="code""#.to_owned(), "code"),
        (
            r#"path="NOTICE""#,
            r#"path="/NOTICE""#.to_owned(),
            "/NOTICE",
        ),
        (r#"path="NOTICE""#, r#"path="""#.to_owned(), "path"),
        (r#"path="NOTICE""#, r#"path="a/../b""#.to_owned(), "a/../b"),
        (r#"path="NOTICE""#, r#"path="./b""#.to_owned(), "./b"),
        (
            r#"path="NOTICE""#,
            r#"path="codes/list.xml""#.to_owned(),
            "codes/list.xml",
        ),
        ("<pack ", "<pack xmlns=\"urn:x\" ".to_owned(), "pack"),
        ("</pack>", String::new(), ""),
    ];
    for (from, to, named) in cases {
        let files = changed("manifest.xml", from, to);
        let Cause::Content { position, message } = refused(&files, "manifest.xml") else {
            panic!("{to}: not a content error");
        };
        assert!(position.is_some(), "{to}: {message}");
        assert!(message.contains(named), "{to}: {message}");
    }
}

#[test]
fn defective_pack_unknown_scenario_element() {
    let files = changed("scenarios.xml", "<match>", "<surprise/><match>");
    let scenarios = &files[3].1;
    let Err(Error::Defective {
        position: read_position,
        message: read_message,
    }) = ScenarioSet::read(scenarios.as_bytes())
    else {
        panic!("the reader accepts the element");
    };
    let Cause::Content { position, message } = refused(&files, "scenarios.xml") else {
        panic!("not a content error");
    };
    assert_eq!((position, &message), (read_position, &read_message));
    assert!(message.contains("surprise"), "{message}");
}

#[test]
fn defective_pack_schema_named_by_a_scenario() {
    let files = dropped("xsd/s.xsd");
    assert!(matches!(refused(&files, "xsd/s.xsd"), Cause::Missing));

    let files = unlisted(fixture(), "xsd/s.xsd");
    assert!(matches!(refused(&files, "xsd/s.xsd"), Cause::Unlisted));

    let files = changed("xsd/s.xsd", "</xs:schema>", "");
    assert!(matches!(refused(&files, "xsd/s.xsd"), Cause::Xml(_)));

    for location in [
        "/xsd/s.xsd",
        "urn:s",
        "https://example.invalid/s.xsd",
        "../xsd/s.xsd",
        "xsd/../../s.xsd",
    ] {
        let files = changed("scenarios.xml", "xsd/s.xsd", location);
        let Cause::Content { message, .. } = refused(&files, "scenarios.xml") else {
            panic!("{location}: not a content error");
        };
        assert!(message.contains(location), "{message}");
    }
}

#[test]
fn defective_pack_schema_included_or_imported() {
    for (path, location) in [
        ("xsd/inc.xsd", "inc.xsd"),
        ("common/imp.xsd", "../common/imp.xsd"),
    ] {
        let line = SCHEMA.lines().position(|l| l.contains(location));
        let line = line.expect("a reference") + 1;
        let check = |files: Files, location: &str| {
            let Cause::Content { position, message } = refused(&files, "xsd/s.xsd") else {
                panic!("{location}: not a content error");
            };
            assert!(message.contains(location), "{message}");
            let position = position.expect("a position");
            assert_eq!(position.line as usize, line, "{message}");
        };
        check(dropped(path), location);
        for other in [
            "/a.xsd",
            "urn:a",
            "https://example.invalid/a.xsd",
            "../../a.xsd",
            "other.xsd",
        ] {
            check(changed("xsd/s.xsd", location, other), other);
        }

        let files = unlisted(fixture(), path);
        assert!(matches!(refused(&files, path), Cause::Unlisted), "{path}");
        let files = changed(path, "<xs:schema", "<xs:schema<");
        assert!(matches!(refused(&files, path), Cause::Xml(_)), "{path}");
    }
}

#[test]
fn schema_set_of_a_pack_is_held_by_location() {
    let files = fixture();
    let pack = load(&files).expect("loads");
    for key in ["xsd/s.xsd", "xsd/inc.xsd", "common/imp.xsd"] {
        let (_, content) = files.iter().find(|(p, _)| p == key).expect("held");
        assert_eq!(pack.schema(key), Some(content.as_bytes()), "{key}");
    }
    for key in [
        "xsd/../xsd/s.xsd",
        "./xsd/s.xsd",
        "/xsd/s.xsd",
        "inc.xsd",
        "xsl/s.xsl",
        "codes/list.xml",
        "scenarios.xml",
        "",
    ] {
        assert_eq!(pack.schema(key), None, "{key}");
    }
}

/// The schemas `root` includes or imports in `pack`, itself among them.
fn closure(pack: &Pack, root: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    while let Some(key) = pending.pop() {
        if !found.insert(key.clone()) {
            continue;
        }
        let bytes = pack.schema(&key).unwrap_or_else(|| panic!("no {key}"));
        let schema = notar_xml::parse_resource(bytes, &notar_xml::Options::default()).expect(&key);
        let top = schema.children(schema.root());
        for child in top.flat_map(|root| schema.children(root)) {
            let location = schema
                .attributes(child)
                .find(|&a| schema.local_name(a) == Some("schemaLocation"));
            let Some(location) = location else { continue };
            let mut path: Vec<&str> = key.split('/').collect();
            path.pop();
            let location = schema.string_value(location);
            for segment in location.split('/') {
                match segment {
                    ".." => assert!(path.pop().is_some(), "{location}"),
                    "." => {}
                    _ => path.push(segment),
                }
            }
            pending.push(path.join("/"));
        }
    }
    found
}

#[test]
fn schema_set_of_each_embedded_root_is_complete() {
    for name in [EN16931, XRECHNUNG] {
        let files = pack_named(name);
        let pack = Pack::load(files.files).expect("loads");
        for path in SCHEMAS {
            assert_eq!(pack.schema(path), Some(content(files, path)), "{path}");
        }
        let roots = [
            ("resources/ubl/2.1/xsd/maindoc/UBL-Invoice-2.1.xsd", 14),
            ("resources/ubl/2.1/xsd/maindoc/UBL-CreditNote-2.1.xsd", 14),
            (CII_ROOT, 4),
        ];
        let mut reached = BTreeSet::new();
        for (root, count) in roots {
            let found = closure(&pack, root);
            assert_eq!(found.len(), count, "{root}");
            reached.extend(found);
        }
        assert!(reached.iter().eq(SCHEMAS), "{reached:?}");
    }
}

/// The `v` attribute of the document element of `result`.
fn value(result: &Document) -> String {
    let element = result
        .children(result.root())
        .find(|&node| result.kind(node) == NodeKind::Element)
        .expect("a document element");
    let attribute = result.attributes(element).next().expect("an attribute");
    result.string_value(attribute).into_owned()
}

#[test]
fn pack_resolver_answers_by_pack_relative_name() {
    let pack = load(&fixture()).expect("loads");
    let resolve = pack.resolver();
    let by_name = resolve("codes/list.xml", None).expect("by name");
    for (href, base) in [
        ("../codes/list.xml", "xsl/s.xsl"),
        ("./../codes/list.xml", "xsl/s.xsl"),
        ("list.xml", "codes/other.xml"),
        ("codes/list.xml", "scenarios.xml"),
    ] {
        let found = resolve(href, Some(base)).unwrap_or_else(|| panic!("{href} from {base}"));
        assert!(Arc::ptr_eq(&found, &by_name), "{href}: parsed once");
    }
}

#[test]
fn pack_resolver_answers_nothing_else() {
    let pack = load(&fixture()).expect("loads");
    let resolve = pack.resolver();
    for href in [
        "../codes/other.xml",
        "../../codes/list.xml",
        "../xsl/../../codes/list.xml",
        "/codes/list.xml",
        "file:../codes/list.xml",
        "https://example.invalid/codes/list.xml",
        "../scenarios.xml",
        "list.xml",
        "",
    ] {
        assert!(resolve(href, Some("xsl/s.xsl")).is_none(), "{href}");
    }
}

#[test]
fn pack_resolver_serves_document_in_a_run() {
    let pack = load(&fixture()).expect("loads");
    let stylesheet = pack.stylesheet("xsl/s.xsl").expect("compiled");
    assert_eq!(stylesheet.base_uri.as_deref(), Some("xsl/s.xsl"));
    let mut options = RunOptions::default();
    options.resolver = Some(pack.resolver());
    let input = notar_xml::parse(b"<r/>", &notar_xml::Options::default()).expect("parses");
    let result = stylesheet.run(&input, &options).expect("runs");
    assert_eq!(value(&result), "A");
}

#[test]
fn pack_resolver_data_file_not_well_formed() {
    let files = changed("codes/list.xml", "</codes>", "");
    assert!(matches!(refused(&files, "codes/list.xml"), Cause::Xml(_)));
}

/// The pack file `signed/minimal.pack`: the fixture pack in pack-file layout.
#[cfg(feature = "loader")]
const SIGNED_PACK: &[u8] = include_bytes!("signed/minimal.pack");

/// An RSA public key (SubjectPublicKeyInfo), which cosign writes only for its non-default
/// algorithms.
#[cfg(feature = "loader")]
const RSA_PUBLIC_KEY: &str = include_str!("signed/rsa.pub");

/// A P-256 key from a fixed scalar, so that signatures are deterministic.
#[cfg(feature = "loader")]
fn test_key(seed: u8) -> p256::ecdsa::SigningKey {
    let scalar = [seed; 32];
    p256::ecdsa::SigningKey::from_bytes(&scalar.into()).expect("a valid scalar")
}

#[cfg(feature = "loader")]
fn public_pem(key: &p256::ecdsa::SigningKey) -> String {
    use p256::pkcs8::EncodePublicKey;
    let line_ending = p256::pkcs8::LineEnding::LF;
    key.verifying_key()
        .to_public_key_pem(line_ending)
        .expect("encodes")
}

/// The base64 of the DER signature of `bytes`, as `cosign sign-blob` prints it.
#[cfg(feature = "loader")]
fn signature_text(bytes: &[u8], key: &p256::ecdsa::SigningKey) -> String {
    use base64ct::{Base64, Encoding};
    use p256::ecdsa::signature::Signer;
    let signature: p256::ecdsa::Signature = key.sign(bytes);
    Base64::encode_string(signature.to_der().as_bytes())
}

/// The same signature with S above half the group order, which Go's `crypto/ecdsa` also emits.
#[cfg(feature = "loader")]
fn high_s_signature_text(bytes: &[u8], key: &p256::ecdsa::SigningKey) -> String {
    use base64ct::{Base64, Encoding};
    use p256::ecdsa::signature::Signer;
    let signature: p256::ecdsa::Signature = key.sign(bytes);
    let (r, s) = signature.normalize_s().split_scalars();
    let high = p256::ecdsa::Signature::from_scalars(r.to_bytes(), (-s).to_bytes()).expect("valid");
    assert_ne!(high, signature.normalize_s(), "S is flipped");
    Base64::encode_string(high.to_der().as_bytes())
}

#[cfg(feature = "loader")]
fn keys(pems: &[&str]) -> TrustedKeys {
    TrustedKeys::from_pem(pems).expect("the keys are P-256 public keys")
}

#[cfg(feature = "loader")]
fn untrusted(result: Result<Pack, Error>) -> Untrusted {
    match result {
        Err(Error::Untrusted(cause)) => cause,
        Err(other) => panic!("not refused as untrusted: {other:?}"),
        Ok(_) => panic!("an untrusted pack is accepted"),
    }
}

/// The offset of the first byte of the content of the manifest entry.
#[cfg(feature = "loader")]
const MANIFEST_CONTENT_AT: usize = b"notar-pack 1\n".len() + 4 + b"manifest.xml".len() + 8;

#[cfg(feature = "loader")]
#[test]
fn signature_fixture_pack_is_the_fixture() {
    assert_eq!(SIGNED_PACK, pack_file(&fixture()));
}

/// The signature `cosign sign-blob --key` made over `signed/minimal.pack`, and its public key.
#[cfg(feature = "loader")]
const COSIGN_SIGNATURE: &str = include_str!("signed/minimal.pack.sig");
#[cfg(feature = "loader")]
const COSIGN_PUBLIC_KEY: &str = include_str!("signed/cosign.pub");

#[cfg(feature = "loader")]
#[test]
fn signature_cosign_fixture_verifies() {
    assert!(
        COSIGN_SIGNATURE.ends_with('\n'),
        "the signature file ends in a newline"
    );
    let cosign = COSIGN_PUBLIC_KEY;
    let other = public_pem(&test_key(2));
    let name = load(&fixture()).expect("loads").manifest().name.clone();
    for pems in [[cosign].to_vec(), [other.as_str(), cosign].to_vec()] {
        let trusted = keys(&pems);
        let pack =
            Pack::from_signed_pack_file(SIGNED_PACK, Some(COSIGN_SIGNATURE.as_bytes()), &trusted)
                .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(pack.manifest().name, name);
    }
    let bare = COSIGN_SIGNATURE.trim_end();
    let trusted = keys(&[cosign]);
    Pack::from_signed_pack_file(SIGNED_PACK, Some(bare.as_bytes()), &trusted).expect("loads");
    let mut changed = SIGNED_PACK.to_vec();
    changed[MANIFEST_CONTENT_AT] ^= 1;
    let refused =
        Pack::from_signed_pack_file(&changed, Some(COSIGN_SIGNATURE.as_bytes()), &trusted);
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
    let foreign = keys(&[&other]);
    let refused =
        Pack::from_signed_pack_file(SIGNED_PACK, Some(COSIGN_SIGNATURE.as_bytes()), &foreign);
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
}

#[cfg(feature = "loader")]
#[test]
fn signature_verifies_under_any_trusted_key() {
    let (signer, other) = (test_key(1), test_key(2));
    let (signer_pem, other_pem) = (public_pem(&signer), public_pem(&other));
    let text = signature_text(SIGNED_PACK, &signer);
    let high = high_s_signature_text(SIGNED_PACK, &signer);
    let signatures = [
        text.clone(),
        format!("{text}\n"),
        format!(" {text}\r\n"),
        high,
    ];
    let orders = [
        [signer_pem.as_str()].to_vec(),
        [signer_pem.as_str(), other_pem.as_str()].to_vec(),
        [other_pem.as_str(), signer_pem.as_str()].to_vec(),
    ];
    let name = load(&fixture()).expect("loads").manifest().name.clone();
    for signature in &signatures {
        for pems in &orders {
            let trusted = keys(pems);
            let pack =
                Pack::from_signed_pack_file(SIGNED_PACK, Some(signature.as_bytes()), &trusted)
                    .unwrap_or_else(|error| panic!("{signature:?}: {error}"));
            assert_eq!(pack.manifest().name, name);
        }
    }
}

#[cfg(feature = "loader")]
#[test]
fn signature_tampered_pack_refused() {
    let signer = test_key(1);
    let trusted = keys(&[&public_pem(&signer)]);
    let signature = signature_text(SIGNED_PACK, &signer);
    let last_at = SIGNED_PACK.len() - 1;
    // Unsigned loading refuses the magic line as defective; a signature check comes first.
    for at in [0, MANIFEST_CONTENT_AT, last_at] {
        let mut bytes = SIGNED_PACK.to_vec();
        bytes[at] ^= 1;
        let refused = Pack::from_signed_pack_file(&bytes, Some(signature.as_bytes()), &trusted);
        assert!(
            matches!(untrusted(refused), Untrusted::Mismatch),
            "byte {at}"
        );
    }
    let mut bytes = SIGNED_PACK.to_vec();
    bytes[0] ^= 1;
    assert!(matches!(
        Pack::from_pack_file(&bytes),
        Err(Error::Defective { .. })
    ));
    // Appended and cut bytes change the file too.
    let longer = [SIGNED_PACK, b"\n"].concat();
    let refused = Pack::from_signed_pack_file(&longer, Some(signature.as_bytes()), &trusted);
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
    let refused = Pack::from_signed_pack_file(
        &SIGNED_PACK[..last_at],
        Some(signature.as_bytes()),
        &trusted,
    );
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
}

#[cfg(feature = "loader")]
#[test]
fn signature_unsigned_or_foreign_key_refused() {
    let (signer, other) = (test_key(1), test_key(2));
    let signature = signature_text(SIGNED_PACK, &signer);
    let trusted = keys(&[&public_pem(&signer)]);
    let refused = Pack::from_signed_pack_file(SIGNED_PACK, None, &trusted);
    assert!(matches!(untrusted(refused), Untrusted::Unsigned));
    let foreign = keys(&[&public_pem(&other)]);
    let refused = Pack::from_signed_pack_file(SIGNED_PACK, Some(signature.as_bytes()), &foreign);
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
    // A signature of other bytes under the trusted key is no signature of these.
    let elsewhere = signature_text(b"other bytes", &signer);
    let refused = Pack::from_signed_pack_file(SIGNED_PACK, Some(elsewhere.as_bytes()), &trusted);
    assert!(matches!(untrusted(refused), Untrusted::Mismatch));
}

#[cfg(feature = "loader")]
#[test]
fn signature_malformed_key_or_signature() {
    use base64ct::{Base64, Encoding};

    let signer = test_key(1);
    let good = public_pem(&signer);
    let key_fault = |pems: &[&str]| match TrustedKeys::from_pem(pems) {
        Err(Error::Untrusted(Untrusted::Key { index, message })) => (index, message),
        other => panic!("{pems:?}: {other:?}"),
    };
    let private = "-----BEGIN ENCRYPTED SIGSTORE PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED SIGSTORE PRIVATE KEY-----\n";
    assert_eq!(key_fault(&[private]).0, 0);
    assert_eq!(key_fault(&[&good, RSA_PUBLIC_KEY]).0, 1);
    assert_eq!(key_fault(&[RSA_PUBLIC_KEY, &good]).0, 0);
    assert_eq!(key_fault(&[&good, &good, "not a PEM"]).0, 2);
    assert_eq!(key_fault(&[""]).0, 0);
    assert_eq!(key_fault(&[&good[..good.len() / 2]]).0, 0);
    assert!(
        !key_fault(&[RSA_PUBLIC_KEY]).1.is_empty(),
        "the refusal names its cause"
    );
    let empty: [&str; 0] = [];
    assert!(matches!(
        TrustedKeys::from_pem(&empty),
        Err(Error::Untrusted(Untrusted::Key { .. }))
    ));

    let trusted = keys(&[&good]);
    let valid = signature_text(SIGNED_PACK, &signer);
    let cases: Vec<(&str, String)> = vec![
        ("empty", String::new()),
        ("blank", " \n".to_owned()),
        ("not base64", "!!! not base64 !!!".to_owned()),
        ("cut base64", valid[..valid.len() - 1].to_owned()),
        ("no DER", Base64::encode_string(&[7_u8; 70])),
        ("too long", Base64::encode_string(&[0x30_u8; 73])),
        ("a tail after the signature", format!("{valid} x")),
    ];
    for (name, signature) in cases {
        let refused =
            Pack::from_signed_pack_file(SIGNED_PACK, Some(signature.as_bytes()), &trusted);
        let Untrusted::Signature { message } = untrusted(refused) else {
            panic!("{name}: not refused as a malformed signature");
        };
        assert!(!message.is_empty(), "{name}");
    }
    // Bytes that are no UTF-8 are not a signature either.
    let refused = Pack::from_signed_pack_file(SIGNED_PACK, Some(&[0xff, 0xfe]), &trusted);
    assert!(matches!(untrusted(refused), Untrusted::Signature { .. }));
}

#[cfg(feature = "loader")]
#[test]
fn signature_refusals_are_worded() {
    let word = |cause: Untrusted| Error::Untrusted(cause).to_string();
    assert_eq!(word(Untrusted::Unsigned), "the pack file has no signature");
    assert_eq!(
        word(Untrusted::Mismatch),
        "the signature does not verify under any trusted key"
    );
    let message = "x".to_owned();
    assert_eq!(
        word(Untrusted::Signature {
            message: message.clone()
        }),
        "the signature is not read: x"
    );
    assert_eq!(
        word(Untrusted::Key { index: 2, message }),
        "trusted key 2 is not a P-256 public key: x"
    );
}

#[cfg(feature = "loader")]
#[test]
fn signature_not_required_loads_unsigned() {
    let pack = Pack::from_pack_file(SIGNED_PACK).expect("loads without a key or a signature");
    let direct = load(&fixture()).expect("loads");
    assert_eq!(pack.manifest().name, direct.manifest().name);
}

/// The embedded EN 16931 pack in pack-file layout loads under its signature and is refused once
/// a byte of it changes.
#[cfg(feature = "loader")]
#[test]
fn tampered_pack_is_refused() {
    let found = &embedded()[0];
    assert!(found.name.starts_with("en16931"), "{}", found.name);
    let bytes = container(&in_pack_order(found.files.to_vec()));
    let signer = test_key(3);
    let signature = signature_text(&bytes, &signer);
    let trusted = keys(&[&public_pem(&signer)]);
    let pack = Pack::from_signed_pack_file(&bytes, Some(signature.as_bytes()), &trusted)
        .expect("the signed pack loads");
    assert_eq!(pack.manifest().name, found.name);

    for at in [MANIFEST_CONTENT_AT, bytes.len() - 1] {
        let mut tampered = bytes.clone();
        tampered[at] ^= 1;
        let refused = Pack::from_signed_pack_file(&tampered, Some(signature.as_bytes()), &trusted);
        assert!(
            matches!(untrusted(refused), Untrusted::Mismatch),
            "byte {at}"
        );
    }
}
