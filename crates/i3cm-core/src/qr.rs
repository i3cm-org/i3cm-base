//! QR codes as SVG: for a text, or for a SEPA credit transfer as the European Payments Council
//! describes it in its guidelines EPC069-12 ("Quick Response Code: guidelines to enable data
//! capture for the initiation of a SEPA credit transfer", known as GiroCode).
//!
//! The payload of a transfer is formatted here (version 002, character set 1 = UTF-8,
//! identification SCT); the QR symbol itself comes from the `qrcode` crate. No I/O, no state:
//! the same request gives the same SVG.

use crate::error::{BaseError, Result};
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use std::str::FromStr;

/// Most bytes (UTF-8) of a `text` to encode. A QR code of version 40 holds 2953 bytes of arbitrary
/// text at level L and 2331 at M; at Q (1663) and H (1273) less fits and the encoder's limit
/// answers first.
pub const MAX_QR_TEXT_BYTES: usize = 2048;
/// Most bytes of a request (JSON) for a QR code.
pub const MAX_QR_REQUEST_BYTES: usize = 16 * 1024;
/// Most bytes of an EPC payload (EPC069-12).
pub const MAX_EPC_PAYLOAD_BYTES: usize = 331;

/// A request: exactly one of `text` and `girocode`; `ecLevel` (`L`, `M`, `Q`, `H`, default
/// `M`) for a text. A transfer is always encoded at level M, as EPC069-12 requires.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct QrRequest {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub girocode: Option<Girocode>,
    #[serde(default)]
    pub ec_level: Option<String>,
}

/// A SEPA credit transfer (EPC069-12 version 002).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Girocode {
    /// Name of the beneficiary, 1 to 70 characters.
    #[serde(default)]
    pub name: String,
    /// IBAN of the beneficiary; spaces are dropped, letters made upper case.
    #[serde(default)]
    pub iban: String,
    /// BIC of the beneficiary's bank (8 or 11 characters); optional in version 002.
    #[serde(default)]
    pub bic: Option<String>,
    /// Amount in euros: a string or number with at most two decimals, 0.01 to 999999999.99.
    #[serde(default)]
    pub amount: Option<Value>,
    /// Purpose code: four upper case letters (ISO 20022 external purpose code).
    #[serde(default)]
    pub purpose: Option<String>,
    /// Structured remittance information: an RF creditor reference (ISO 11649).
    #[serde(default)]
    pub reference: Option<String>,
    /// Unstructured remittance information, at most 140 characters; not with `reference`.
    #[serde(default)]
    pub remittance: Option<String>,
    /// Beneficiary to originator information, at most 70 characters.
    #[serde(default)]
    pub info: Option<String>,
}

/// A rendered code: the encoded text, the SVG and the number of modules per side (without the
/// quiet zone).
#[derive(Debug, Clone)]
pub struct Qr {
    pub payload: String,
    pub svg: String,
    pub modules: usize,
}

/// Parse a request from JSON (the body of `POST /v1/qr`, the argument of the module function).
pub fn parse_request(json: &str) -> Result<QrRequest> {
    if json.len() > MAX_QR_REQUEST_BYTES {
        return Err(
            BaseError::invalid("qr.too_large", "the request is too large")
                .with("maxBytes", MAX_QR_REQUEST_BYTES)
                .with("bytes", json.len()),
        );
    }
    serde_json::from_str(json)
        .map_err(|e| BaseError::invalid("qr.bad_request", format!("not a QR request: {e}")))
}

/// Render a request as SVG.
pub fn render(req: &QrRequest) -> Result<Qr> {
    let ec = match req.ec_level.as_deref() {
        None => EcLevel::M,
        Some("L" | "l") => EcLevel::L,
        Some("M" | "m") => EcLevel::M,
        Some("Q" | "q") => EcLevel::Q,
        Some("H" | "h") => EcLevel::H,
        Some(x) => {
            return Err(BaseError::invalid(
                "qr.bad_ec_level",
                "the error correction level is L, M, Q or H",
            )
            .with("ecLevel", x));
        }
    };
    let payload = match (&req.text, &req.girocode) {
        (Some(t), None) => {
            if t.is_empty() {
                return Err(BaseError::invalid("qr.bad_request", "text is empty"));
            }
            if t.len() > MAX_QR_TEXT_BYTES {
                return Err(BaseError::invalid(
                    "qr.too_large",
                    "the text is too long for a QR code",
                )
                .with("maxBytes", MAX_QR_TEXT_BYTES)
                .with("bytes", t.len()));
            }
            t.clone()
        }
        (None, Some(g)) => {
            if ec != EcLevel::M {
                return Err(BaseError::invalid(
                    "qr.bad_ec_level",
                    "a transfer (girocode) is encoded at level M",
                )
                .with("ecLevel", req.ec_level.clone().unwrap_or_default()));
            }
            epc_payload(g)?
        }
        _ => {
            return Err(BaseError::invalid(
                "qr.bad_request",
                "give exactly one of text and girocode",
            ));
        }
    };
    let code = QrCode::with_error_correction_level(payload.as_bytes(), ec).map_err(|_| {
        let (level, max) = level_capacity(ec);
        BaseError::invalid("qr.too_large", format!("the text does not fit into a QR code at level {level}: at most {max} bytes of arbitrary text"))
            .with("ecLevel", level)
            .with("maxBytes", max.min(MAX_QR_TEXT_BYTES))
            .with("bytes", payload.len())
    })?;
    let svg = code
        .render::<svg::Color>()
        .min_dimensions(200, 200)
        .quiet_zone(true)
        .build();
    Ok(Qr {
        payload,
        svg,
        modules: code.width(),
    })
}

/// Name and capacity of a level: the bytes of arbitrary text (byte mode) a QR code of version 40
/// holds. Texts of digits or upper case letters only are encoded more densely and fit more.
fn level_capacity(ec: EcLevel) -> (&'static str, usize) {
    match ec {
        EcLevel::L => ("L", 2953),
        EcLevel::M => ("M", 2331),
        EcLevel::Q => ("Q", 1663),
        EcLevel::H => ("H", 1273),
    }
}

/// The EPC payload of a transfer (version 002), lines separated by LF, trailing empty lines left
/// out. Every field is checked; the first that fails names itself in the error.
pub fn epc_payload(g: &Girocode) -> Result<String> {
    let name = text_field(&g.name, "name", 70, "qr.bad_name")?;
    if name.is_empty() {
        return Err(BaseError::invalid(
            "qr.bad_name",
            "the name of the beneficiary is missing",
        ));
    }
    let iban = iban(&g.iban)?;
    let bic = match opt(&g.bic) {
        None => String::new(),
        Some(b) => bic(b)?,
    };
    let amount = match &g.amount {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.trim().is_empty() => String::new(),
        Some(v) => format!("EUR{}", amount(v)?),
    };
    let purpose = match opt(&g.purpose) {
        None => String::new(),
        Some(p) => {
            if p.len() != 4 || !p.bytes().all(|c| c.is_ascii_uppercase()) {
                return Err(BaseError::invalid(
                    "qr.bad_purpose",
                    "the purpose code is four upper case letters (ISO 20022)",
                )
                .with("purpose", p));
            }
            p.to_string()
        }
    };
    let reference = match opt(&g.reference) {
        None => String::new(),
        Some(r) => rf_reference(r)?,
    };
    let remittance = text_field(
        g.remittance.as_deref().unwrap_or(""),
        "remittance",
        140,
        "qr.bad_remittance",
    )?;
    if !reference.is_empty() && !remittance.is_empty() {
        return Err(BaseError::invalid(
            "qr.bad_remittance",
            "give either a structured reference or an unstructured remittance, not both",
        ));
    }
    let info = text_field(g.info.as_deref().unwrap_or(""), "info", 70, "qr.bad_info")?;
    let mut lines = vec![
        "BCD".to_string(),
        "002".into(),
        "1".into(),
        "SCT".into(),
        bic,
        name,
        iban,
        amount,
        purpose,
        reference,
        remittance,
        info,
    ];
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let payload = lines.join("\n");
    if payload.len() > MAX_EPC_PAYLOAD_BYTES {
        return Err(BaseError::invalid(
            "qr.too_large",
            "the transfer is longer than an EPC payload may be",
        )
        .with("maxBytes", MAX_EPC_PAYLOAD_BYTES)
        .with("bytes", payload.len()));
    }
    Ok(payload)
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// A free text field: trimmed, at most `max` characters, no control characters (a line break
/// would shift the fields after it) and no format characters (a bidi override would show the
/// name of the beneficiary reversed in the payer's app, a zero-width character hides in it).
fn text_field(s: &str, field: &str, max: usize, id: &str) -> Result<String> {
    let s = s.trim();
    if s.chars().any(|c| c.is_control() || crate::is_format(c)) {
        return Err(BaseError::invalid(id, format!("{field} holds a line break, another control character or an invisible format character")).with("field", field));
    }
    let n = s.chars().count();
    if n > max {
        return Err(
            BaseError::invalid(id, format!("{field} is longer than {max} characters"))
                .with("field", field)
                .with("max", max)
                .with("length", n),
        );
    }
    Ok(s.to_string())
}

/// ISO 7064 MOD 97-10 over an alphanumeric string (letters count 10 to 35); `None` for other
/// characters.
fn mod97(s: &str) -> Option<u32> {
    let mut r: u32 = 0;
    for c in s.chars() {
        let v = c.to_digit(36)?;
        r = if v < 10 {
            (r * 10 + v) % 97
        } else {
            (r * 100 + v) % 97
        };
    }
    Some(r)
}

/// Check digits of IBAN and RF reference: the first four characters move to the end, the rest
/// modulo 97 must be 1.
fn check_97(s: &str) -> bool {
    s.len() > 4 && mod97(&format!("{}{}", &s[4..], &s[..4])) == Some(1)
}

/// An IBAN: two letters, two check digits, up to 30 letters or digits (15 to 34 characters in
/// all), check digits valid.
pub fn iban(input: &str) -> Result<String> {
    let s: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let shape = (15..=34).contains(&s.len())
        && s.is_ascii()
        && s[..2].bytes().all(|c| c.is_ascii_uppercase())
        && s[2..4].bytes().all(|c| c.is_ascii_digit())
        && s[4..].bytes().all(|c| c.is_ascii_alphanumeric());
    if !shape {
        return Err(BaseError::invalid(
            "qr.bad_iban",
            "not an IBAN: two letters, two check digits and up to 30 letters or digits",
        )
        .with("iban", input));
    }
    if !check_97(&s) {
        return Err(
            BaseError::invalid("qr.bad_iban", "the check digits of the IBAN do not match")
                .with("iban", input),
        );
    }
    Ok(s)
}

/// A BIC: four letters (bank), two letters (country), two letters or digits (location),
/// optionally three letters or digits (branch).
pub fn bic(input: &str) -> Result<String> {
    let s: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let b = s.as_bytes();
    let ok = (b.len() == 8 || b.len() == 11)
        && b[..6].iter().all(u8::is_ascii_uppercase)
        && b[6..].iter().all(u8::is_ascii_alphanumeric);
    if !ok {
        return Err(
            BaseError::invalid("qr.bad_bic", "not a BIC: 8 or 11 letters and digits")
                .with("bic", input),
        );
    }
    Ok(s)
}

/// An RF creditor reference (ISO 11649): `RF`, two check digits, 1 to 21 letters or digits,
/// check digits valid.
pub fn rf_reference(input: &str) -> Result<String> {
    let s: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let shape = (5..=25).contains(&s.len())
        && s.is_ascii()
        && s.starts_with("RF")
        && s[2..4].bytes().all(|c| c.is_ascii_digit())
        && s[4..].bytes().all(|c| c.is_ascii_alphanumeric());
    if !shape {
        return Err(BaseError::invalid(
            "qr.bad_reference",
            "not an RF creditor reference: RF, two check digits and up to 21 letters or digits",
        )
        .with("reference", input));
    }
    if !check_97(&s) {
        return Err(BaseError::invalid(
            "qr.bad_reference",
            "the check digits of the RF creditor reference do not match",
        )
        .with("reference", input));
    }
    Ok(s)
}

/// An amount in euros as the payload writes it: at most two decimals, no trailing zeros
/// (`12.3`, `1`), 0.01 to 999999999.99.
pub fn amount(v: &Value) -> Result<String> {
    let raw = match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        other => {
            return Err(
                BaseError::invalid("qr.bad_amount", "the amount is a string or a number")
                    .with("amount", other.clone()),
            );
        }
    };
    let bad =
        |d: &str| BaseError::invalid("qr.bad_amount", d.to_string()).with("amount", raw.clone());
    if raw.is_empty()
        || !raw.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        || raw.starts_with('.')
        || raw.ends_with('.')
    {
        return Err(bad(
            "the amount is a decimal number with a point, such as 12.30",
        ));
    }
    let d = Decimal::from_str(&raw)
        .map_err(|_| bad("the amount is a decimal number with a point, such as 12.30"))?
        .normalize();
    if d.scale() > 2 {
        return Err(bad("the amount has more than two decimals"));
    }
    if d < Decimal::new(1, 2) || d > Decimal::new(99_999_999_999, 2) {
        return Err(bad("the amount is 0.01 to 999999999.99 euros"));
    }
    Ok(d.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn giro(v: Value) -> Result<String> {
        epc_payload(&serde_json::from_value(v).unwrap())
    }

    fn id(r: Result<String>) -> String {
        r.unwrap_err().error_id
    }

    /// The example of the EPC guidelines (a donation to the Red Cross of Belgium), written as
    /// version 002.
    #[test]
    fn the_example_of_the_guidelines() {
        let p = giro(json!({"bic": "BPOTBEB1", "name": "Red Cross of Belgium", "iban": "BE72000000001616", "amount": "1.00", "purpose": "CHAR",
            "remittance": "Urgency fund", "info": "Sample EPC QR code"}))
        .unwrap();
        assert_eq!(
            p,
            "BCD\n002\n1\nSCT\nBPOTBEB1\nRed Cross of Belgium\nBE72000000001616\nEUR1\nCHAR\n\nUrgency fund\nSample EPC QR code"
        );
    }

    /// A transfer with a structured reference and a name outside ASCII; trailing empty fields
    /// are left out.
    #[test]
    fn a_structured_reference_ends_the_payload() {
        let p = giro(json!({"bic": "BHBLDEHHXXX", "name": "Franz Mustermänn", "iban": "DE71 1102 2033 0123 4567 89", "amount": 12.3, "purpose": "GDDS",
            "reference": "RF18 5390 0754 7034"}))
        .unwrap();
        assert_eq!(
            p,
            "BCD\n002\n1\nSCT\nBHBLDEHHXXX\nFranz Mustermänn\nDE71110220330123456789\nEUR12.3\nGDDS\nRF18539007547034"
        );
    }

    /// Version 002 needs no BIC and no amount: the reader asks for the amount.
    #[test]
    fn bic_and_amount_are_optional() {
        let p = giro(json!({"name": "Muster GmbH", "iban": "de89370400440532013000"})).unwrap();
        assert_eq!(p, "BCD\n002\n1\nSCT\n\nMuster GmbH\nDE89370400440532013000");
        let p = giro(json!({"name": "Muster GmbH", "iban": "DE89370400440532013000", "bic": "", "amount": null, "remittance": "Invoice 4711"})).unwrap();
        assert_eq!(
            p,
            "BCD\n002\n1\nSCT\n\nMuster GmbH\nDE89370400440532013000\n\n\n\nInvoice 4711"
        );
    }

    #[test]
    fn iban_checksum() {
        for ok in [
            "DE89370400440532013000",
            "AT611904300234573201",
            "NL91ABNA0417164300",
            "FR1420041010050500013M02606",
            "GB82 WEST 1234 5698 7654 32",
        ] {
            assert!(iban(ok).is_ok(), "{ok}");
        }
        // one digit changed, two digits swapped, wrong check digits
        for bad in [
            "DE89370400440532013001",
            "DE89370400440532010300",
            "DE00370400440532013000",
            "AT621904300234573201",
        ] {
            let e = iban(bad).unwrap_err();
            assert_eq!(e.error_id, "qr.bad_iban", "{bad}");
            assert!(
                e.description.contains("do not match"),
                "{bad}: {}",
                e.description
            );
        }
        // shape: too short, too long, no country, letters as check digits, other characters
        for bad in [
            "DE8937040044",
            "DE893704004405320130000000000000000",
            "1289370400440532013000",
            "DEAB370400440532013000",
            "DE89-3704-0044-0532-0130-00",
            "DE89370400440532013ä00",
        ] {
            let e = iban(bad).unwrap_err();
            assert_eq!(e.error_id, "qr.bad_iban", "{bad}");
            assert!(
                !e.description.contains("do not match"),
                "{bad}: {}",
                e.description
            );
        }
        assert_eq!(
            id(giro(json!({"name": "X", "iban": "DE89370400440532013001"}))),
            "qr.bad_iban"
        );
        assert_eq!(id(giro(json!({"name": "X"}))), "qr.bad_iban");
    }

    #[test]
    fn rf_reference_checksum() {
        for ok in [
            "RF18539007547034",
            "RF18 0000 0000 0539 0075 4703 4",
            "rf471234567890",
            "RF45G72UUR",
        ] {
            assert!(rf_reference(ok).is_ok(), "{ok}");
        }
        for bad in ["RF19539007547034", "RF18539007547043", "RF00G72UUR"] {
            let e = rf_reference(bad).unwrap_err();
            assert_eq!(e.error_id, "qr.bad_reference", "{bad}");
            assert!(e.description.contains("do not match"), "{bad}");
        }
        // not RF, too long, no check digits, other characters
        for bad in [
            "XX18539007547034",
            "RF18000000000000000000539007547034",
            "RFAB539007547034",
            "RF18-539007547034",
            "RF18",
        ] {
            assert_eq!(
                rf_reference(bad).unwrap_err().error_id,
                "qr.bad_reference",
                "{bad}"
            );
        }
    }

    #[test]
    fn bic_shape() {
        for ok in ["BPOTBEB1", "BHBLDEHHXXX", "cobadeffxxx", "DEUT DE FF"] {
            assert!(bic(ok).is_ok(), "{ok}");
        }
        for bad in [
            "BPOTBEB",
            "BPOTBEB1X",
            "BP0TBEB1",
            "BPOTBEB1XX!",
            "12345678",
        ] {
            assert_eq!(bic(bad).unwrap_err().error_id, "qr.bad_bic", "{bad}");
        }
    }

    #[test]
    fn amounts() {
        let ok = |v: Value| amount(&v).unwrap();
        assert_eq!(ok(json!("12.30")), "12.3");
        assert_eq!(ok(json!("1.00")), "1");
        assert_eq!(ok(json!("0.01")), "0.01");
        assert_eq!(ok(json!("999999999.99")), "999999999.99");
        assert_eq!(ok(json!(100)), "100");
        assert_eq!(ok(json!(12.5)), "12.5");
        assert_eq!(ok(json!("12.500")), "12.5");
        for bad in [
            json!("0"),
            json!("0.00"),
            json!("0.001"),
            json!("12.345"),
            json!("1000000000"),
            json!("1e3"),
            json!("-5"),
            json!("1,50"),
            json!("EUR12"),
            json!(".5"),
            json!("5."),
            json!(true),
            json!(-1),
            json!(0.005),
        ] {
            assert_eq!(amount(&bad).unwrap_err().error_id, "qr.bad_amount", "{bad}");
        }
    }

    #[test]
    fn fields_are_checked() {
        let base = json!({"name": "Muster GmbH", "iban": "DE89370400440532013000"});
        let with = |k: &str, v: Value| {
            let mut b = base.clone();
            b[k] = v;
            giro(b)
        };
        assert_eq!(id(with("name", json!(""))), "qr.bad_name");
        assert_eq!(id(with("name", json!("x".repeat(71)))), "qr.bad_name");
        assert!(
            with("name", json!("ä".repeat(70))).is_ok(),
            "70 characters, 140 bytes"
        );
        assert_eq!(id(with("name", json!("Muster\nGmbH"))), "qr.bad_name");
        assert_eq!(id(with("bic", json!("XYZ"))), "qr.bad_bic");
        assert_eq!(id(with("purpose", json!("char"))), "qr.bad_purpose");
        assert_eq!(id(with("purpose", json!("CHARI"))), "qr.bad_purpose");
        assert_eq!(
            id(with("purpose", json!("1234"))),
            "qr.bad_purpose",
            "letters only"
        );
        assert!(with("purpose", json!("SALA")).is_ok());
        // bidi overrides and zero-width characters are refused like line breaks
        assert_eq!(id(with("name", json!("Muster\u{202E}HbmG"))), "qr.bad_name");
        assert_eq!(
            id(with("remittance", json!("Invoice\u{200B}4711"))),
            "qr.bad_remittance"
        );
        assert_eq!(id(with("info", json!("\u{FEFF}thanks"))), "qr.bad_info");
        assert_eq!(
            id(with("reference", json!("RF19539007547034"))),
            "qr.bad_reference"
        );
        assert_eq!(
            id(with("remittance", json!("x".repeat(141)))),
            "qr.bad_remittance"
        );
        assert!(with("remittance", json!("x".repeat(140))).is_ok());
        assert_eq!(id(with("info", json!("x".repeat(71)))), "qr.bad_info");
        assert_eq!(id(with("info", json!("a\rb"))), "qr.bad_info");
        let mut both = base.clone();
        both["reference"] = json!("RF18539007547034");
        both["remittance"] = json!("Invoice 4711");
        assert_eq!(id(giro(both)), "qr.bad_remittance");
    }

    /// Each field may be at its longest, but not all at once: the payload has at most 331
    /// bytes, counted in UTF-8.
    #[test]
    fn the_payload_has_at_most_331_bytes() {
        let p = giro(json!({"bic": "BHBLDEHHXXX", "name": "x".repeat(70), "iban": "DE89370400440532013000", "amount": "999999999.99", "purpose": "GDDS",
            "remittance": "y".repeat(140), "info": "z".repeat(40)}))
        .unwrap();
        assert_eq!(p.len(), 323);
        let e = giro(json!({"bic": "BHBLDEHHXXX", "name": "x".repeat(70), "iban": "DE89370400440532013000", "amount": "999999999.99", "purpose": "GDDS",
            "remittance": "y".repeat(140), "info": "z".repeat(70)}))
        .unwrap_err();
        assert_eq!(e.error_id, "qr.too_large");
        assert_eq!(e.params["maxBytes"], 331);
        assert_eq!(e.params["bytes"], 353);
        let e = giro(json!({"name": "ä".repeat(70), "iban": "DE89370400440532013000", "remittance": "ö".repeat(100)})).unwrap_err();
        assert_eq!(e.error_id, "qr.too_large", "170 characters, 340 bytes");
    }

    #[test]
    fn requests() {
        let r = parse_request(r#"{"girocode": {"name": "Red Cross of Belgium", "iban": "BE72000000001616", "amount": "1"}}"#).unwrap();
        let q = render(&r).unwrap();
        assert!(q.payload.starts_with("BCD\n002\n1\nSCT\n"));
        assert!(
            q.svg.contains("<svg") && q.svg.ends_with("</svg>"),
            "{}",
            q.svg
        );
        assert!(!q.svg.contains("script"));
        assert!(q.modules >= 21);
        // the same request, the same code
        assert_eq!(render(&r).unwrap().svg, q.svg);
        let t =
            render(&parse_request(r#"{"text": "https://example.org/", "ecLevel": "H"}"#).unwrap())
                .unwrap();
        assert_eq!(t.payload, "https://example.org/");
        let err = |s: &str| {
            parse_request(s)
                .and_then(|r| render(&r))
                .map(|_| ())
                .unwrap_err()
                .error_id
        };
        assert_eq!(err("{}"), "qr.bad_request");
        assert_eq!(err("not json"), "qr.bad_request");
        assert_eq!(err(r#"{"text": ""}"#), "qr.bad_request");
        assert_eq!(
            err(r#"{"text": "a", "girocode": {"name": "X", "iban": "BE72000000001616"}}"#),
            "qr.bad_request"
        );
        assert_eq!(err(r#"{"text": "a", "colour": "red"}"#), "qr.bad_request");
        assert_eq!(
            err(r#"{"girocode": {"name": "X", "iban": "BE72000000001616", "currency": "USD"}}"#),
            "qr.bad_request"
        );
        assert_eq!(err(r#"{"text": "a", "ecLevel": "X"}"#), "qr.bad_ec_level");
        assert_eq!(
            err(r#"{"girocode": {"name": "X", "iban": "BE72000000001616"}, "ecLevel": "H"}"#),
            "qr.bad_ec_level"
        );
        assert!(
            render(
                &parse_request(
                    r#"{"girocode": {"name": "X", "iban": "BE72000000001616"}, "ecLevel": "M"}"#
                )
                .unwrap()
            )
            .is_ok()
        );
        let long = json!({"text": "x".repeat(MAX_QR_TEXT_BYTES + 1)}).to_string();
        assert_eq!(err(&long), "qr.too_large");
        assert!(
            render(
                &parse_request(&json!({"text": "x".repeat(MAX_QR_TEXT_BYTES)}).to_string())
                    .unwrap()
            )
            .is_ok(),
            "the longest text fits at level M"
        );
        // at level H the longest text does not fit: the encoder's limit answers
        let e = parse_request(
            &json!({"text": "x".repeat(MAX_QR_TEXT_BYTES), "ecLevel": "H"}).to_string(),
        )
        .and_then(|r| render(&r))
        .unwrap_err();
        assert_eq!(e.error_id, "qr.too_large");
        assert_eq!(
            (e.params["ecLevel"].as_str(), e.params["maxBytes"].as_u64()),
            (Some("H"), Some(1273)),
            "{e:?}"
        );
        assert!(
            render(
                &parse_request(&json!({"text": "x".repeat(1663), "ecLevel": "Q"}).to_string())
                    .unwrap()
            )
            .is_ok(),
            "1663 bytes fit at Q"
        );
        let e = parse_request(&json!({"text": "x".repeat(1664), "ecLevel": "Q"}).to_string())
            .and_then(|r| render(&r))
            .unwrap_err();
        assert_eq!(e.params["maxBytes"], 1663);
        assert!(
            render(
                &parse_request(&json!({"text": "x".repeat(1273), "ecLevel": "H"}).to_string())
                    .unwrap()
            )
            .is_ok(),
            "1273 bytes fit at H"
        );
        let huge = format!(r#"{{"text": "{}"}}"#, "x".repeat(MAX_QR_REQUEST_BYTES));
        assert_eq!(parse_request(&huge).unwrap_err().error_id, "qr.too_large");
    }
}
