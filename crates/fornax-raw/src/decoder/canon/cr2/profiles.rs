use crate::decoder::canon::CanonCrxCfa;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cr2Profile {
    /// Full-frame `(0, 0)` 2x2 Bayer pattern before `ActiveArea` shift.
    pub cfa: CanonCrxCfa,
    /// True when Canon's ColorData black level is known-corrupt (EOS 1000D
    /// family).
    pub invalid_black_level: bool,
    /// Fallback black level when ColorData lacks one or `invalid_black_level`
    /// is true.
    pub fallback_black_level: Option<u16>,
    /// Fallback white level when ColorData lacks
    /// `SpecularWhiteLevel`/`NormalWhiteLevel`.
    pub fallback_white_level: Option<u32>,
}

pub fn profile_for_model(model: Option<&str>) -> Cr2Profile {
    let key = model.map(normalize_model).unwrap_or_default();
    let cfa = match key.as_str() {
        "CANON EOS 50D"
        | "CANON EOS 60D"
        | "CANON EOS 7D"
        | "CANON EOS 5D MARK II"
        | "CANON EOS-1D MARK IV"
        | "CANON EOS-1DS MARK II"
        | "CANON EOS 550D"
        | "CANON EOS REBEL T2I"
        | "CANON EOS KISS X4"
        | "CANON EOS 600D"
        | "CANON EOS REBEL T3I"
        | "CANON EOS KISS X5"
        | "CANON EOS 1200D"
        | "CANON EOS REBEL T5"
        | "CANON EOS KISS X70"
        | "CANON EOS 1300D"
        | "CANON EOS REBEL T6"
        | "CANON EOS KISS X80"
        | "CANON EOS 2000D"
        | "CANON EOS REBEL T7"
        | "CANON EOS KISS X90"
        | "CANON EOS 4000D"
        | "CANON EOS REBEL T100"
        | "CANON EOS 3000D"
        | "CANON POWERSHOT G10"
        | "CANON POWERSHOT G15"
        | "CANON POWERSHOT S100"
        | "CANON POWERSHOT S100V"
        | "CANON POWERSHOT S110" => CanonCrxCfa::Gbrg,
        _ => CanonCrxCfa::Rggb,
    };

    let (invalid_black_level, fallback_black_level) = match key.as_str() {
        "CANON EOS 1000D" | "CANON EOS DIGITAL REBEL XS" | "CANON EOS KISS F" => (true, Some(256)),
        "CANON EOS 20D" => (false, Some(126)),
        "CANON EOS 350D" | "CANON EOS DIGITAL REBEL XT" | "CANON EOS KISS DIGITAL N" => {
            (false, Some(128))
        }
        "CANON POWERSHOT G7 X" => (false, Some(511)),
        _ => (false, None),
    };

    let fallback_white_level = match key.as_str() {
        "CANON EOS 20D"
        | "CANON EOS 350D"
        | "CANON EOS DIGITAL REBEL XT"
        | "CANON EOS KISS DIGITAL N"
        | "CANON POWERSHOT G9"
        | "CANON POWERSHOT G10"
        | "CANON POWERSHOT G11"
        | "CANON POWERSHOT S90"
        | "CANON POWERSHOT SX1 IS"
        | "CANON POWERSHOT SX40 HS" => Some(4095),
        "CANON EOS 30D" => Some(3398),
        "CANON EOS 400D" | "CANON EOS DIGITAL REBEL XTI" | "CANON EOS KISS DIGITAL X" => Some(4058),
        "CANON EOS 5D" => Some(3692),
        "CANON EOS 40D" => Some(13600),
        "CANON EOS-1D MARK II" | "CANON EOS-1D MARK II N" => Some(3700),
        "CANON EOS-1DS MARK II" => Some(4060),
        "CANON EOS-1D MARK III" => Some(15100),
        "CANON EOS M3"
        | "CANON EOS M10"
        | "CANON POWERSHOT G1 X"
        | "CANON POWERSHOT G1 X MARK II"
        | "CANON POWERSHOT G3 X"
        | "CANON POWERSHOT G5 X"
        | "CANON POWERSHOT G9 X" => Some(16000),
        "CANON POWERSHOT G12"
        | "CANON POWERSHOT G15"
        | "CANON POWERSHOT G16"
        | "CANON POWERSHOT G7 X"
        | "CANON POWERSHOT S95"
        | "CANON POWERSHOT S100"
        | "CANON POWERSHOT S100V"
        | "CANON POWERSHOT S110"
        | "CANON POWERSHOT S120"
        | "CANON POWERSHOT SX50 HS"
        | "CANON POWERSHOT SX60 HS" => Some(4000),
        _ => None,
    };

    Cr2Profile {
        cfa,
        invalid_black_level,
        fallback_black_level,
        fallback_white_level,
    }
}

pub fn normalize_model(model: &str) -> String {
    let mut normalized = String::with_capacity(model.len());
    for word in model.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        for ch in word.chars() {
            normalized.extend(ch.to_uppercase());
        }
    }
    normalized
}
