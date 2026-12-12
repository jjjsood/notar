//! A load-only rule pack selects exactly the guideline identifiers it names: a near miss gets the
//! no-scenario report, never an error.

mod common;

use common::{corpus_root, fixed_clock};
use notar::{Options, RulePack, Validator, Verdict};

const FACTURX_XRECHNUNG: &str = "facturx-1.09.2-xrechnung-1.2-2.3";
const FR_CTC: &str = "fr-ctc-1.4.0.04";

/// A CII invoice that names the guideline `identifier`.
fn cii(identifier: &str) -> String {
    format!(
        "<rsm:CrossIndustryInvoice \
         xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\" \
         xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\">\
         <rsm:ExchangedDocumentContext><ram:GuidelineSpecifiedDocumentContextParameter>\
         <ram:ID>{identifier}</ram:ID>\
         </ram:GuidelineSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext>\
         </rsm:CrossIndustryInvoice>"
    )
}

/// What a validator over `held` alone says of a CII invoice naming `identifier`: the scenario it
/// chose, and the verdict.
fn judged(held: Vec<RulePack>, identifier: &str) -> (Option<String>, Verdict) {
    let validator = Validator::new(held).expect("one pack");
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    let report = validator
        .validate(cii(identifier).as_bytes(), &options)
        .unwrap_or_else(|error| panic!("{identifier:?}: {error}"));
    (report.scenario, report.verdict)
}

#[test]
fn load_only_packs_give_the_no_scenario_report_for_near_misses() {
    let Some(corpus) = corpus_root() else { return };
    let cius = "urn:cen.eu:en16931:2017#compliant#urn:xoev-de:kosit:standard:xrechnung_";
    let french = "urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:1p0:extended-ctc-fr";
    let legacy: Vec<String> = ["1.2", "2.0", "2.1", "2.2", "2.3"]
        .map(|version| format!("{cius}{version}"))
        .to_vec();
    let mut legacy_near = vec![
        format!("{cius}2.4"),
        format!("{cius}1."),
        format!("{cius}3.0"),
        "urn:xeinkauf.de:kosit:xrechnung_2.3".to_owned(),
        french.to_owned(),
    ];
    legacy_near.extend(legacy.iter().flat_map(|id| {
        [
            format!(" {id}"),
            format!("{id} "),
            format!("{id}.1"),
            id.to_uppercase(),
            id.replacen("urn:cen.eu:en16931:2017#compliant#", "", 1),
        ]
    }));
    let french_near = vec![
        french.replace("conformant", "compliant"),
        french.replace("1p0", "2p0"),
        format!("{french}:other"),
        format!(" {french}"),
        format!("{french}\n"),
        french.to_uppercase(),
        french.replacen("urn:cen.eu:en16931:2017#conformant#", "", 1),
        format!("{cius}2.3"),
        String::new(),
    ];
    let cases = [
        (FACTURX_XRECHNUNG, legacy, legacy_near),
        (FR_CTC, vec![french.to_owned()], french_near),
    ];

    for (name, own, near) in cases {
        let path = corpus.join("packs").join(format!("{name}.pack"));
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipped: no pack file {}", path.display());
            continue;
        };
        let load = || RulePack::from_pack_file(&bytes).expect("the pack loads");
        for identifier in &own {
            let (scenario, _) = judged(vec![load()], identifier);
            assert!(scenario.is_some(), "{name}: {identifier:?} selects nothing");
        }
        for identifier in &near {
            let (scenario, verdict) = judged(vec![load()], identifier);
            assert_eq!(scenario, None, "{name}: {identifier:?}");
            assert_eq!(verdict, Verdict::Invalid, "{name}: {identifier:?}");
        }
    }
}
