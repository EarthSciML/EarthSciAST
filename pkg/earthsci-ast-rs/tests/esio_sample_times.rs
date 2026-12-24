//! `DataProvider::sample_times`: the anchors of the source records a
//! provider's sample at `t` holds, checked against the records the sample
//! actually delivers. Every test file here encodes its record in its values,
//! so the record a sample read is known from the sample alone. Mirrors the
//! Julia `test/provider_sample_times_test.jl`.

#![cfg(feature = "esio")]

use std::path::Path;

use earthsci_ast::esio_provider::{
    DocumentProviderOptions, EsioProvider, providers_from_document_with,
};
use earthsci_ast::provider::{DataProvider, ProviderError};
use ndarray::{ArrayD, IxDyn};
use serde_json::{Value, json};
use time::OffsetDateTime;

/// A NetCDF-3 classic file holding one `float NOX(dims...)`, fixed dimensions
/// only, its values in row-major order.
fn write_nc(path: &Path, dims: &[(&str, u32)], values: &[f32]) {
    fn name(out: &mut Vec<u8>, s: &str) {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s.as_bytes());
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    assert_eq!(
        values.len(),
        dims.iter().map(|d| d.1 as usize).product::<usize>()
    );
    let mut h = b"CDF\x01".to_vec();
    h.extend(0u32.to_be_bytes()); // numrecs
    h.extend(0x0Au32.to_be_bytes()); // NC_DIMENSION
    h.extend((dims.len() as u32).to_be_bytes());
    for (d, n) in dims {
        name(&mut h, d);
        h.extend(n.to_be_bytes());
    }
    h.extend([0u8; 8]); // no global attributes
    h.extend(0x0Bu32.to_be_bytes()); // NC_VARIABLE
    h.extend(1u32.to_be_bytes());
    name(&mut h, "NOX");
    h.extend((dims.len() as u32).to_be_bytes());
    for i in 0..dims.len() as u32 {
        h.extend(i.to_be_bytes());
    }
    h.extend([0u8; 8]); // no variable attributes
    h.extend(5u32.to_be_bytes()); // NC_FLOAT
    h.extend((values.len() as u32 * 4).to_be_bytes()); // vsize
    let begin = h.len() as u32 + 4;
    h.extend(begin.to_be_bytes());
    for v in values {
        h.extend(v.to_be_bytes());
    }
    std::fs::write(path, h).unwrap();
}

fn instant(unix: f64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(unix as i64).unwrap()
}

fn options(window: (f64, f64)) -> DocumentProviderOptions {
    DocumentProviderOptions {
        window: Some((instant(window.0), instant(window.1))),
        ..Default::default()
    }
}

fn build(doc: &Value, dir: &Path, opts: &DocumentProviderOptions, key: &str) -> EsioProvider {
    let provs = providers_from_document_with(doc, &dir.join("cache"), opts).unwrap();
    provs
        .into_iter()
        .find(|(k, _)| k == key)
        .unwrap_or_else(|| panic!("no provider {key}"))
        .1
}

/// Two parameters reading source `S`: `Emis.pair` receives two records per
/// sample (its first axis is the record axis `rec`), `Emis.single` one.
fn models(d: &mut Value) {
    d["index_sets"] = json!({
        "rec": {"kind": "interval", "size": 2, "records": true},
        "row": {"kind": "interval", "size": 2}
    });
    let param = |shape: Value| {
        json!({"type": "parameter", "units": "mol/s", "shape": shape,
               "update": {"kind": "data", "source": "S",
                          "from": {"file_variable": "NOX"}}})
    };
    d["models"] = json!({"Emis": {"variables": {
        "pair": param(json!(["rec", "row"])),
        "single": param(json!(["row"])),
    }}});
}

// --- an hourly source anchored at :30 ------------------------------------ //

const DAY: f64 = 1451606400.0; // 2016-01-01T00:00:00Z
const START: f64 = DAY + 1800.0; // the first record, 2016-01-01T00:30:00Z
const W0: f64 = DAY + 3.0 * 3600.0; // the run window, 03:00Z ..
const W1: f64 = DAY + 6.0 * 3600.0; // .. 06:00Z: neither end an anchor

/// Hourly records from 00:30Z on 2016-01-01, in daily files of 24 records
/// (each file anchored at 00:30), two days of them. Record `g` (counted from
/// the first) holds `NOX = [10 g, 10 g + 1]`. `end` is the source's end.
fn hourly_doc(dir: &Path, end: &str) -> Value {
    for day in 0..2u32 {
        let vals: Vec<f32> = (0..24u32)
            .flat_map(|k| {
                let g = (24 * day + k) as f32;
                [10.0 * g, 10.0 * g + 1.0]
            })
            .collect();
        write_nc(
            &dir.join(format!("h_201601{:02}.ncf", day + 1)),
            &[("TSTEP", 24), ("ROW", 2)],
            &vals,
        );
    }
    let mut d = json!({
        "esm": "2.0.0",
        "data_sources": {"S": {
            "kind": "grid",
            "source": {"url_template": format!("file://{}/h_{{date:%Y%m%d}}.ncf", dir.display())},
            "temporal": {
                "start": "2016-01-01T00:30:00Z", "end": end,
                "file_period": "P1D", "frequency": "PT1H",
                "records_per_file": 24, "time_variable": "TSTEP"
            },
            "metadata": {"esio_format": "netcdf"}
        }}
    });
    models(&mut d);
    d
}

/// The model time (seconds from the window start, the document declaring no
/// origin) of hourly record `g`'s anchor.
fn hour(g: u32) -> f64 {
    START + 3600.0 * f64::from(g) - W0
}

/// The records a sample's values encode, one per entry of its record axis.
fn records_of(values: &[f64], per_record: usize) -> Vec<u32> {
    values
        .chunks(per_record)
        .map(|r| {
            assert_eq!(r[1], r[0] + 1.0, "{values:?}");
            (r[0] / 10.0) as u32
        })
        .collect()
}

/// What the provider for `key` delivers at `t`, read two ways: through
/// `refresh` on a fresh provider (the run-time path) and statelessly through
/// `sample_with_selection_at`. They must agree; the records they hold are
/// returned with the provider's `sample_times(t)`.
fn sampled(doc: &Value, dir: &Path, window: (f64, f64), key: &str, t: f64) -> (Vec<f64>, Vec<f64>) {
    let mut p = build(doc, dir, &options(window), key);
    let times = p.sample_times(t).unwrap();
    let a = p
        .refresh(t)
        .unwrap()
        .expect("a fresh provider delivers its record");
    let all = vec![earthsci_ast::AxisSel::All; a.ndim()];
    let b = p.sample_with_selection_at(t, &all).unwrap();
    assert_eq!(a, b, "{key} at {t}");
    (times, a.iter().copied().collect())
}

/// `sample_times(t)` for `key` against the anchors of the records the sample
/// holds, given those records' anchors by `anchor`.
fn check(
    doc: &Value,
    dir: &Path,
    window: (f64, f64),
    key: &str,
    t: f64,
    anchor: impl Fn(u32) -> f64,
) -> Vec<f64> {
    let (times, values) = sampled(doc, dir, window, key, t);
    let held: Vec<f64> = records_of(&values, 2).into_iter().map(anchor).collect();
    assert_eq!(times, held, "{key} at t = {t}: values {values:?}");
    times
}

#[test]
fn missing_successor_file_holds_before_source_end() {
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    std::fs::remove_file(dir.path().join("h_20160102.ncf")).unwrap();
    assert_eq!(
        check(&d, dir.path(), (W0, W1), "Emis.pair", hour(23), hour),
        [hour(23), hour(23)]
    );
}

#[test]
fn a_two_record_hourly_source_at_half_past() {
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    let w = (W0, W1);
    let p = build(&d, dir.path(), &options(w), "Emis.pair");
    assert_eq!(p.time_origin(), W0);
    // The window's own refresh times: its start (primed) and the in-window
    // anchors 03:30, 04:30, 05:30.
    assert_eq!(p.refresh_times(), vec![0.0, hour(3), hour(4), hour(5)]);

    // Between anchors (04:10): 03:30 and 04:30.
    let t = 4200.0;
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", t, hour),
        vec![hour(3), hour(4)]
    );
    // Exactly at an anchor (04:30): that record and the next.
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", hour(4), hour),
        vec![hour(4), hour(5)]
    );
    // Before the first in-window anchor (the window starts at 03:00, no
    // anchor): the record of 02:30, before the window, then 03:30.
    for t in [0.0, 1000.0] {
        assert_eq!(
            check(&d, dir.path(), w, "Emis.pair", t, hour),
            vec![hour(2), hour(3)]
        );
    }
    // The last interval (05:45): the successor 06:30 lies past the window's
    // end (06:00).
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", 9900.0, hour),
        vec![hour(5), hour(6)]
    );
    // Every anchor in the window is a refresh time, to the bit.
    for a in p.sample_times(hour(4)).unwrap() {
        assert!(p.refresh_times().iter().any(|r| r.to_bits() == a.to_bits()));
    }
}

#[test]
fn a_two_record_sample_crosses_into_the_next_file() {
    // 23:30Z on 2016-01-01 is the last record of the first daily file; its
    // successor is the first record of the next.
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    let w = (W0, DAY + 86400.0 + 3600.0);
    let t = hour(23) + 600.0;
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", t, hour),
        vec![hour(23), hour(24)]
    );
}

#[test]
fn at_the_sources_end_the_bracket_holds_its_last_record() {
    // The source ends at 06:30Z: the record of 05:30 has no successor, and
    // the sample holds it twice.
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-01T06:30:00Z");
    let w = (W0, W1);
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", 9900.0, hour),
        vec![hour(5), hour(5)]
    );
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", hour(4), hour),
        vec![hour(4), hour(5)]
    );
}

#[test]
fn a_one_record_parameter_holds_the_record_at_or_before_t() {
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    let w = (W0, W1);
    for (t, g) in [(0.0, 2), (4200.0, 3), (hour(4), 4), (9900.0, 5)] {
        assert_eq!(
            check(&d, dir.path(), w, "Emis.single", t, hour),
            vec![hour(g)],
            "t = {t}"
        );
    }
}

#[test]
fn a_record_table_column_holds_its_tables_record() {
    // A record filter makes the source a record table, read by its own
    // record anchor.
    let dir = tempfile::tempdir().unwrap();
    let mut d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    d["data_sources"]["S"]["record_filter"] = json!({"require_finite": ["NOX"]});
    d["models"]["Emis"]["variables"]
        .as_object_mut()
        .unwrap()
        .remove("pair");
    let w = (W0, W1);
    for (t, g) in [(0.0, 2), (4200.0, 3), (hour(5), 5)] {
        assert_eq!(
            check(&d, dir.path(), w, "Emis.single", t, hour),
            vec![hour(g)],
            "t = {t}"
        );
    }
}

#[test]
fn a_time_before_the_sources_start_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let d = hourly_doc(dir.path(), "2016-01-03T00:30:00Z");
    let p = build(&d, dir.path(), &options((W0, W1)), "Emis.pair");
    let e = p.sample_times(START - W0 - 1.0).unwrap_err().to_string();
    assert!(e.contains("precedes the source's first record"), "{e}");
}

// --- a monthly (calendar) source ------------------------------------------ //

const JAN: f64 = 1451606400.0; // 2016-01-01T00:00:00Z
const MONTHS: [f64; 5] = [
    JAN,
    1454284800.0, // 2016-02-01
    1456790400.0, // 2016-03-01
    1459468800.0, // 2016-04-01
    1462060800.0, // 2016-05-01
];

/// Monthly records, one file a month, January to April 2016: month `m`
/// holds `NOX = [10 m, 10 m + 1]`.
fn monthly_doc(dir: &Path) -> Value {
    for m in 1..=4u32 {
        let v = (10 * m) as f32;
        write_nc(
            &dir.join(format!("m_{m:02}.ncf")),
            &[("TSTEP", 1), ("ROW", 2)],
            &[v, v + 1.0],
        );
    }
    let mut d = json!({
        "esm": "2.0.0",
        "data_sources": {"S": {
            "kind": "grid",
            "source": {"url_template": format!("file://{}/m_{{date:%m}}.ncf", dir.display())},
            "temporal": {
                "start": "2016-01-01T00:00:00Z", "end": "2016-05-01T00:00:00Z",
                "file_period": "P1M", "frequency": "P1M",
                "records_per_file": 1, "time_variable": "TSTEP"
            },
            "metadata": {"esio_format": "netcdf"}
        }}
    });
    models(&mut d);
    d
}

#[test]
fn a_monthly_source_holds_calendar_months() {
    let dir = tempfile::tempdir().unwrap();
    let d = monthly_doc(dir.path());
    let w = (JAN, MONTHS[3]); // January to March
    let month = |m: u32| MONTHS[m as usize - 1] - JAN;
    let feb15 = 1455494400.0 - JAN;
    let feb29_23h = MONTHS[2] - 3600.0 - JAN;
    let mar20 = 1458432000.0 - JAN;
    // One record: February through its leap day.
    assert_eq!(
        check(&d, dir.path(), w, "Emis.single", feb29_23h, month),
        vec![month(2)]
    );
    // Two: [Feb, Mar] on 2016-02-15, and [Mar, Apr] on 2016-03-20, April
    // being past the window's end.
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", feb15, month),
        vec![month(2), month(3)]
    );
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", mar20, month),
        vec![month(3), month(4)]
    );
    // At the month's anchor itself.
    assert_eq!(
        check(&d, dir.path(), w, "Emis.pair", month(3), month),
        vec![month(3), month(4)]
    );
}

// --- const providers -------------------------------------------------------- //

#[test]
fn a_const_source_holds_no_timed_record() {
    let dir = tempfile::tempdir().unwrap();
    write_nc(&dir.path().join("c.ncf"), &[("ROW", 2)], &[7.0, 8.0]);
    let d = json!({
        "esm": "2.0.0",
        "index_sets": {"row": {"kind": "interval", "size": 2}},
        "data_sources": {"S": {
            "kind": "grid",
            "source": {"url_template": format!("file://{}/c.ncf", dir.path().display())},
            "metadata": {"esio_format": "netcdf"}
        }},
        "models": {"Emis": {"variables": {"c": {
            "type": "parameter", "units": "mol/s", "shape": ["row"],
            "update": {"kind": "data", "source": "S", "from": {"file_variable": "NOX"}}
        }}}}
    });
    let mut p = build(&d, dir.path(), &options((W0, W1)), "Emis.c");
    assert!(p.refresh_times().is_empty());
    assert_eq!(p.sample_times(0.0).unwrap(), Vec::<f64>::new());
    assert_eq!(p.sample_times(1.0e9).unwrap(), Vec::<f64>::new());
    assert_eq!(
        p.sample().unwrap().iter().copied().collect::<Vec<_>>(),
        vec![7.0, 8.0]
    );
}

struct Fixed(Vec<f64>);

impl DataProvider for Fixed {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(ArrayD::zeros(IxDyn(&[1])))
    }

    fn refresh_times(&self) -> Vec<f64> {
        self.0.clone()
    }
}

#[test]
fn the_default_answers_for_a_const_provider_and_refuses_a_discrete_one() {
    assert_eq!(Fixed(vec![]).sample_times(3.0).unwrap(), Vec::<f64>::new());
    let e = Fixed(vec![0.0, 10.0]).sample_times(3.0).unwrap_err();
    assert!(e.to_string().contains("sample_times"), "{e}");
}
