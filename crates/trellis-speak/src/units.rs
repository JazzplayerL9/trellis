//! Quantities as an engineer says them: `0.4mm` becomes `0.4 millimeters`, `±0.005"` becomes
//! `plus or minus 5 thou`.
//!
//! The model reads `mm` letter by letter. A list of pronunciations cannot help with most units,
//! because `in`, `A` or `m` are units only after a number, and because the ending depends on the
//! number and the next word: "1 millimeter", "3 millimeters wide", "a 3 millimeter hole". So
//! this only touches text next to a number and leaves everything else as it was. Where a text
//! could mean something else ("5 in stock", "the 90s") it is left alone.
//!
//! It runs before [`crate::lexicon`], so the user's own list still has the last word on how the
//! resulting words sound. Marks like `[word](/IPA/)` pass through untouched.

/// Symbol, for one, for several. Symbols are case-sensitive; the longest that fits wins.
const UNITS: &[(&str, &str, &str)] = &[
    // Length, area, volume
    ("nm", "nanometer", "nanometers"),
    ("µm", "micron", "microns"),
    ("um", "micron", "microns"),
    ("mm", "millimeter", "millimeters"),
    ("cm", "centimeter", "centimeters"),
    ("m", "meter", "meters"),
    ("km", "kilometer", "kilometers"),
    (INCH, "inch", "inches"),
    ("\"", "inch", "inches"),
    ("″", "inch", "inches"),
    ("ft", "foot", "feet"),
    ("mm²", "square millimeter", "square millimeters"),
    ("cm²", "square centimeter", "square centimeters"),
    ("m²", "square meter", "square meters"),
    ("in²", "square inch", "square inches"),
    ("ft²", "square foot", "square feet"),
    ("mm³", "cubic millimeter", "cubic millimeters"),
    ("cm³", "cubic centimeter", "cubic centimeters"),
    ("m³", "cubic meter", "cubic meters"),
    ("in³", "cubic inch", "cubic inches"),
    ("ft³", "cubic foot", "cubic feet"),
    ("mL", "milliliter", "milliliters"),
    ("ml", "milliliter", "milliliters"),
    ("L", "liter", "liters"),
    // Mass, force, torque, pressure
    ("mg", "milligram", "milligrams"),
    ("g", "gram", "grams"),
    ("kg", "kilogram", "kilograms"),
    ("oz", "ounce", "ounces"),
    ("lb", "pound", "pounds"),
    ("lbs", "pound", "pounds"),
    ("lbf", "pound force", "pounds force"),
    ("kgf", "kilogram force", "kilograms force"),
    ("mN", "millinewton", "millinewtons"),
    ("N", "newton", "newtons"),
    ("kN", "kilonewton", "kilonewtons"),
    ("N·m", "newton meter", "newton meters"),
    ("N*m", "newton meter", "newton meters"),
    ("N-m", "newton meter", "newton meters"),
    ("Nm", "newton meter", "newton meters"),
    ("N·mm", "newton millimeter", "newton millimeters"),
    ("kN·m", "kilonewton meter", "kilonewton meters"),
    ("ft-lb", "foot pound", "foot pounds"),
    ("ft-lbs", "foot pound", "foot pounds"),
    ("ft·lb", "foot pound", "foot pounds"),
    ("ft·lbf", "foot pound", "foot pounds"),
    ("lb-ft", "foot pound", "foot pounds"),
    ("lbf·ft", "foot pound", "foot pounds"),
    ("in-lb", "inch pound", "inch pounds"),
    ("in-lbs", "inch pound", "inch pounds"),
    ("in·lb", "inch pound", "inch pounds"),
    ("lbf·in", "inch pound", "inch pounds"),
    ("oz-in", "inch ounce", "inch ounces"),
    ("Pa", "pascal", "pascals"),
    ("kPa", "kilopascal", "kilopascals"),
    ("MPa", "megapascal", "megapascals"),
    ("GPa", "gigapascal", "gigapascals"),
    ("mbar", "millibar", "millibars"),
    ("psi", PSI, PSI),
    ("ksi", KSI, KSI),
    ("HRC", "Rockwell C", "Rockwell C"),
    // Angle, temperature
    ("°", "degree", "degrees"),
    ("deg", "degree", "degrees"),
    ("°C", "degree Celsius", "degrees Celsius"),
    ("°F", "degree Fahrenheit", "degrees Fahrenheit"),
    // Time, speed, frequency
    ("ns", "nanosecond", "nanoseconds"),
    ("µs", "microsecond", "microseconds"),
    ("us", "microsecond", "microseconds"),
    ("ms", "millisecond", "milliseconds"),
    (SECOND, "second", "seconds"),
    ("sec", "second", "seconds"),
    ("min", "minute", "minutes"),
    ("h", "hour", "hours"),
    ("hr", "hour", "hours"),
    ("hrs", "hour", "hours"),
    ("rpm", RPM, RPM),
    ("RPM", RPM, RPM),
    ("mph", "mile per hour", "miles per hour"),
    ("km/h", "kilometer per hour", "kilometers per hour"),
    ("fps", "frame per second", "frames per second"),
    ("Hz", "hertz", "hertz"),
    ("kHz", "kilohertz", "kilohertz"),
    ("MHz", "megahertz", "megahertz"),
    ("GHz", "gigahertz", "gigahertz"),
    // Flow, power, energy, electricity
    ("cfm", CFM, CFM),
    ("CFM", CFM, CFM),
    ("gpm", "gallon per minute", "gallons per minute"),
    ("mW", "milliwatt", "milliwatts"),
    ("W", "watt", "watts"),
    ("kW", "kilowatt", "kilowatts"),
    ("MW", "megawatt", "megawatts"),
    ("hp", "horsepower", "horsepower"),
    ("J", "joule", "joules"),
    ("kJ", "kilojoule", "kilojoules"),
    ("Wh", "watt hour", "watt hours"),
    ("kWh", "kilowatt hour", "kilowatt hours"),
    ("BTU", BTU, BTU),
    ("mV", "millivolt", "millivolts"),
    ("V", "volt", "volts"),
    ("kV", "kilovolt", "kilovolts"),
    ("µA", "microamp", "microamps"),
    ("mA", "milliamp", "milliamps"),
    ("A", "amp", "amps"),
    ("mAh", "milliamp hour", "milliamp hours"),
    ("Ah", "amp hour", "amp hours"),
    ("Ω", "ohm", "ohms"),
    ("kΩ", "kilo ohm", "kilo ohms"),
    ("MΩ", "mega ohm", "mega ohms"),
    ("pF", "picofarad", "picofarads"),
    ("nF", "nanofarad", "nanofarads"),
    ("µF", "microfarad", "microfarads"),
    ("uF", "microfarad", "microfarads"),
    ("µH", "microhenry", "microhenries"),
    ("mH", "millihenry", "millihenries"),
    ("dB", "decibel", "decibels"),
    // Computing
    ("kB", "kilobyte", "kilobytes"),
    ("KB", "kilobyte", "kilobytes"),
    ("MB", "megabyte", "megabytes"),
    ("GB", "gigabyte", "gigabytes"),
    ("TB", "terabyte", "terabytes"),
    ("KiB", "kibibyte", "kibibytes"),
    ("MiB", "mebibyte", "mebibytes"),
    ("GiB", "gibibyte", "gibibytes"),
    ("TiB", "tebibyte", "tebibytes"),
    ("kbps", "kilobit per second", "kilobits per second"),
    ("Mbps", "megabit per second", "megabits per second"),
    ("Gbps", "gigabit per second", "gigabits per second"),
    ("px", "pixel", "pixels"),
    ("dpi", DPI, DPI),
];

// Said letter by letter in one breath; "K S I" in plain text is spoken with a pause.
const PSI: &str = "[psi](/pˌiˌɛsˈI/)";
const KSI: &str = "[ksi](/kˌAˌɛsˈI/)";
const RPM: &str = "[rpm](/ˌɑɹpˌiˈɛm/)";
const CFM: &str = "[cfm](/sˌiˌɛfˈɛm/)";
const BTU: &str = "[btu](/bˌitˌijˈu/)";
const DPI: &str = "[dpi](/dˌipˌiˈI/)";
const INCH: &str = "in";
const SECOND: &str = "s";

/// What may stand after the slash of a unit (`mm/s²`), and how it is said after "per".
const PER: &[(&str, &str)] = &[
    ("s", "second"),
    ("s²", "second squared"),
    ("min", "minute"),
    ("h", "hour"),
    ("hr", "hour"),
    ("rev", "rev"),
    ("tooth", "tooth"),
    ("mm", "millimeter"),
    ("cm", "centimeter"),
    ("m", "meter"),
    ("in", "inch"),
    ("ft", "foot"),
    ("mm²", "square millimeter"),
    ("cm²", "square centimeter"),
    ("m²", "square meter"),
    ("in²", "square inch"),
    ("ft²", "square foot"),
    ("cm³", "cubic centimeter"),
    ("m³", "cubic meter"),
    ("in³", "cubic inch"),
    ("L", "liter"),
    ("kg", "kilogram"),
    ("K", "kelvin"),
    ("°C", "degree Celsius"),
    ("°", "degree"),
];

/// Signs before a number, what is said for them, and whether that needs no unit after it.
const SIGNS: &[(&str, &str, bool)] = &[
    ("±", "plus or minus ", true),
    ("+/-", "plus or minus ", true),
    ("≤", "at most ", true),
    ("≥", "at least ", true),
    ("≈", "about ", true),
    ("~", "about ", true),
    ("Ø", "diameter ", true),
    ("⌀", "diameter ", true),
    (METRIC_THREAD, "M ", true),
    ("-", "minus ", false),
    ("−", "minus ", false),
];

const METRIC_THREAD: &str = "M";

/// Words that follow a quantity without being what it measures: "3 millimeters *wide*", but "a
/// 3 millimeter *hole*". Short lists of prepositions, verbs and adjectives do for speech.
const FOLLOWING: &[&str] = &[
    "a",
    "above",
    "across",
    "after",
    "against",
    "ago",
    "along",
    "an",
    "and",
    "apart",
    "are",
    "around",
    "as",
    "at",
    "away",
    "because",
    "before",
    "behind",
    "below",
    "beneath",
    "between",
    "but",
    "by",
    "can",
    "clear",
    "could",
    "deep",
    "did",
    "do",
    "does",
    "down",
    "during",
    "each",
    "extra",
    "for",
    "from",
    "gives",
    "had",
    "has",
    "have",
    "high",
    "higher",
    "if",
    "in",
    "inside",
    "instead",
    "into",
    "is",
    "it",
    "just",
    "larger",
    "left",
    "less",
    "long",
    "longer",
    "lower",
    "max",
    "maximum",
    "may",
    "might",
    "min",
    "minimum",
    "more",
    "must",
    "of",
    "off",
    "on",
    "only",
    "or",
    "out",
    "outside",
    "over",
    "past",
    "per",
    "plus",
    "remain",
    "remaining",
    "right",
    "shorter",
    "should",
    "since",
    "so",
    "square",
    "tall",
    "taller",
    "than",
    "that",
    "the",
    "then",
    "thick",
    "thicker",
    "thinner",
    "this",
    "through",
    "to",
    "too",
    "total",
    "under",
    "until",
    "up",
    "used",
    "versus",
    "was",
    "were",
    "when",
    "where",
    "which",
    "while",
    "wide",
    "wider",
    "will",
    "with",
    "within",
    "without",
    "would",
    "you",
];

/// What makes "5 in" inches when more text follows.
const DIMENSIONS: &[&str] = &[
    "deep", "diameter", "high", "long", "pipe", "square", "tall", "thick", "wide",
];

/// `text` with every quantity spelled out.
#[must_use]
pub fn spell_out(text: &str) -> String {
    let text = plain_symbols(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    let mut quoted = false;
    while let Some(c) = rest.chars().next() {
        let before = out.chars().next_back();
        let used = if let Some(len) = mark(rest) {
            out.push_str(rest.get(..len).unwrap_or(""));
            len
        } else if let Some((len, said)) = quantity(rest, &out, quoted) {
            out.push_str(&said);
            len
        } else {
            // All of a number that is no quantity, so that its end is not taken for one.
            let len = if before.is_none_or(|b| !is_word(b)) {
                digits(rest).unwrap_or_else(|| c.len_utf8())
            } else {
                c.len_utf8()
            };
            quoted ^= c == '"';
            out.push_str(rest.get(..len).unwrap_or(""));
            len
        };
        rest = rest.get(used..).unwrap_or("");
    }
    out
}

/// One way of writing each symbol: a single micro sign, a single middle dot, plain spaces and
/// raised digits.
fn plain_symbols(text: &str) -> String {
    let mut text: String = text
        .chars()
        .map(|c| match c {
            '\u{3bc}' => 'µ',
            '\u{22c5}' | '\u{2219}' => '·',
            '\u{2126}' => 'Ω',
            '\u{a0}' | '\u{202f}' | '\u{2009}' => ' ',
            other => other,
        })
        .collect();
    for unit in ["mm", "cm", "m", "in", "ft", "s"] {
        for (raised, digit) in [('²', '2'), ('³', '3')] {
            text = text.replace(&format!("{unit}^{digit}"), &format!("{unit}{raised}"));
        }
    }
    text
}

/// The length of the pronunciation mark `[word](/IPA/)` at the start of `text`.
fn mark(text: &str) -> Option<usize> {
    let (word, _) = text.strip_prefix('[')?.split_once("](/")?;
    let ipa = word.len() + "[](/".len();
    let (sound, _) = text.get(ipa..)?.split_once("/)")?;
    (!word.contains('[')).then_some(ipa + sound.len() + "/)".len())
}

/// The quantity at the start of `text`: how long it is, and how it is said. `out` is what was
/// said before; `quoted` tells that a quotation mark is still open.
fn quantity(text: &str, out: &str, quoted: bool) -> Option<(usize, String)> {
    let before = out.chars().next_back();
    if before.is_some_and(|b| is_word(b) || matches!(b, '/' | '.' | '[' | '#')) {
        return None;
    }
    let sign = SIGNS.iter().find(|(sign, ..)| text.starts_with(sign));
    let (mut at, mut said, mut enough) = (0, String::new(), false);
    if let Some(&(sign, words, alone)) = sign {
        if !alone && before.is_some_and(|b| !b.is_whitespace() && b != '(') {
            return None;
        }
        (at, enough) = (sign.len(), alone);
        said.push_str(words);
        if alone && sign != METRIC_THREAD && text.get(at..)?.starts_with(' ') {
            at += 1;
        }
    }
    let metric = sign.is_some_and(|(sign, ..)| *sign == METRIC_THREAD);
    let first = Number::read(text.get(at..)?)?;
    if metric && !first.is_thread_size() {
        return None;
    }
    at += first.len;
    said.push_str(&first.said);
    let mut last = first;
    let mut alone = true;
    while let Some((gap, next)) = joined(text.get(at..)?, &["x", "×", " x ", " × "]) {
        if last.said == "0" {
            break; // 0x10 is a hexadecimal number
        }
        at += gap + next.len;
        said.push_str(" by ");
        said.push_str(&next.said);
        last = Number { one: false, ..next };
        (enough, alone) = (true, false);
    }
    if let Some((gap, next)) = joined(text.get(at..)?, &["-", "–", " - ", " – "]) {
        let end = at + gap + next.len;
        let several = Number { one: false, ..next };
        if let Some(unit) = Unit::read(text.get(end..)?, &several, out, quoted) {
            let said = format!("{said} to {} {}", several.said, unit.said);
            return Some((end + unit.len, said));
        }
    }
    let rest = text.get(at..)?;
    if let Some(unit) = Unit::read(rest, &last, out, quoted) {
        let thou = last.thou().filter(|_| alone && unit.is_inch);
        let said = match thou {
            Some(thou) => format!("{}{thou} thou", said.strip_suffix(&last.said)?),
            None => format!("{said} {}", unit.said),
        };
        return Some((at + unit.len, said));
    }
    if let Some(pitch) = last.fraction.then(|| inch_thread(rest)).flatten() {
        return Some((at + 1 + pitch.len(), format!("{said} {pitch}")));
    }
    let ends = rest.chars().next().is_none_or(|c| !is_word(c));
    (enough && !last.fraction && (ends || !metric)).then_some((at, said))
}

/// The threads per inch in `-20`, as in `1/4-20`.
fn inch_thread(text: &str) -> Option<&str> {
    let text = text.strip_prefix('-')?;
    let pitch = text.get(..2)?;
    let ends = text.get(2..)?.chars().next().is_none_or(|c| !is_word(c));
    (ends && pitch.chars().all(|c| c.is_ascii_digit())).then_some(pitch)
}

/// The number after one of `signs` at the start of `text`, and the length of the sign.
fn joined(text: &str, signs: &[&str]) -> Option<(usize, Number)> {
    signs.iter().find_map(|sign| {
        let next = Number::read(text.strip_prefix(sign)?)?;
        Some((sign.len(), next))
    })
}

struct Number {
    len: usize,
    said: String,
    /// It takes the singular: 1, or less than one as a fraction.
    one: bool,
    fraction: bool,
}

impl Number {
    /// `12`, `1,000.5`, `.25`, `3/8`, `1 1/2` or `1-1/2`.
    fn read(text: &str) -> Option<Self> {
        if let Some((len, said)) = fraction(text) {
            return Some(Self {
                len,
                said,
                one: true,
                fraction: true,
            });
        }
        let len = digits(text)?;
        let whole = text.get(..len)?;
        let part = text.get(len..)?.strip_prefix([' ', '-']).and_then(fraction);
        if let Some((part_len, part)) = part.filter(|_| is_integer(whole)) {
            let part = match part.as_str() {
                "half" | "quarter" => format!("a {part}"),
                _ => part,
            };
            return Some(Self {
                len: len + 1 + part_len,
                said: format!("{whole} and {part}"),
                one: false,
                fraction: true,
            });
        }
        let zero = if whole.starts_with('.') { "0" } else { "" };
        Some(Self {
            len,
            said: format!("{zero}{whole}"),
            one: whole == "1",
            fraction: false,
        })
    }

    /// Thousandths of an inch, if it is a whole number of them below a hundred.
    fn thou(&self) -> Option<&str> {
        let thou = self.said.strip_prefix("0.0")?;
        let thou = (thou.len() == 2 && is_integer(thou)).then(|| thou.trim_start_matches('0'))?;
        (!thou.is_empty()).then_some(thou)
    }

    /// Whether `M` and this can be a metric thread.
    fn is_thread_size(&self) -> bool {
        let whole = self.said.split('.').next().unwrap_or("");
        !self.fraction && is_integer(whole) && whole.len() <= 2
    }
}

/// A fraction of an inch, as drills and bolts have them, and how it is said.
fn fraction(text: &str) -> Option<(usize, String)> {
    let (over, rest) = text.split_once('/')?;
    let under: &str = rest.get(..rest.chars().take_while(char::is_ascii_digit).count())?;
    let after = rest.get(under.len()..)?.chars().next();
    if !is_integer(over) || after.is_some_and(|c| matches!(c, '/' | '.')) {
        return None;
    }
    let count: u32 = over.parse().ok()?;
    if count == 0 || count >= under.parse().ok()? {
        return None;
    }
    let name = match under {
        "2" => return Some((over.len() + 2, "half".to_owned())),
        "4" if count == 1 => return Some((over.len() + 2, "quarter".to_owned())),
        "4" => "quarter",
        "8" => "eighth",
        "16" => "sixteenth",
        "32" => "thirty-second",
        "64" => "sixty-fourth",
        _ => return None,
    };
    let ending = if count == 1 { "" } else { "s" };
    let len = over.len() + 1 + under.len();
    Some((len, format!("{count} {name}{ending}")))
}

/// The length of the number without a sign at the start of `text`.
fn digits(text: &str) -> Option<usize> {
    let mut len = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let inside = matches!(c, '.' | ',') && chars.peek().is_some_and(char::is_ascii_digit);
        if !c.is_ascii_digit() && !(inside && (len > 0 || c == '.')) {
            break;
        }
        len += 1;
    }
    (len > 0).then_some(len)
}

fn is_integer(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit())
}

struct Unit {
    len: usize,
    said: String,
    is_inch: bool,
}

impl Unit {
    /// The unit of `number` at the start of `text`, which may begin with a space or a hyphen.
    fn read(text: &str, number: &Number, out: &str, quoted: bool) -> Option<Self> {
        let gap = text.chars().next().filter(|c| matches!(c, ' ' | '-'));
        let start = text.strip_prefix([' ', '-']).unwrap_or(text);
        let fits = |symbol: &str| {
            let after = start.strip_prefix(symbol)?;
            let next = after.chars().next();
            let per = after.strip_prefix('/').and_then(per);
            let slash = after.strip_prefix('/').and_then(|t| t.chars().next());
            let open = per.is_none() && slash.is_some_and(char::is_alphabetic);
            let ends =
                next.is_none_or(|c| !is_word(c) && !matches!(c, '²' | '³' | '^' | '·' | '°'));
            (ends && !open).then_some((after, per))
        };
        let (symbol, one, many, (after, per)) = UNITS
            .iter()
            .filter_map(|&(symbol, one, many)| Some((symbol, one, many, fits(symbol)?)))
            .max_by_key(|(symbol, ..)| symbol.len())?;
        if !is_meant(symbol, gap, number, after, out, quoted) {
            return None;
        }
        let single = number.one || gap == Some('-') || measures_something(after);
        let mut said = if single { one } else { many }.to_owned();
        let mut len = text.len() - after.len();
        if let Some((per_len, words)) = per {
            said = format!("{} per {words}", if number.one { one } else { many });
            len += 1 + per_len;
        }
        Some(Self {
            len,
            said,
            is_inch: matches!(one, "inch") && per.is_none(),
        })
    }
}

/// What stands after the slash, up to a word's end.
fn per(text: &str) -> Option<(usize, &'static str)> {
    PER.iter()
        .filter(|(symbol, _)| {
            text.strip_prefix(symbol).is_some_and(|after| {
                let next = after.chars().next();
                next.is_none_or(|c| !is_word(c) && !matches!(c, '²' | '³' | '^'))
            })
        })
        .max_by_key(|(symbol, _)| symbol.len())
        .map(|&(symbol, words)| (symbol.len(), words))
}

/// Whether `symbol` is a unit here, and not a word, a closing quotation mark or a decade.
fn is_meant(
    symbol: &str,
    gap: Option<char>,
    number: &Number,
    after: &str,
    out: &str,
    quoted: bool,
) -> bool {
    let letters = symbol.chars().count();
    match (symbol, gap) {
        ("\"" | "″", _) => gap.is_none() && !quoted,
        (_, Some('-')) if letters == 1 || after.starts_with('-') => false,
        (INCH, Some(' ')) => {
            let ends = after
                .chars()
                .next()
                .is_none_or(|c| !c.is_whitespace() && c != '-');
            let small = number.fraction || number.said.starts_with("0.");
            ends || next_word(after).is_some_and(|word| {
                DIMENSIONS.contains(&word) || (small && !FOLLOWING.contains(&word))
            })
        }
        (SECOND, None) => {
            let decade = ["the ", "The ", "early ", "late ", "mid-"];
            number.said.len() < 4 && !decade.iter().any(|word| out.ends_with(word))
        }
        _ => true,
    }
}

/// Whether the quantity describes the next word: "a 3 mm hole".
fn measures_something(after: &str) -> bool {
    next_word(after).is_some_and(|word| {
        !word.ends_with("ly") && !FOLLOWING.contains(&word.to_lowercase().as_str())
    })
}

/// The word one space after a unit.
fn next_word(after: &str) -> Option<&str> {
    let word = after.strip_prefix(' ')?;
    let end = word
        .find(|c: char| !c.is_alphabetic())
        .unwrap_or(word.len());
    word.get(..end).filter(|word| !word.is_empty())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests;
