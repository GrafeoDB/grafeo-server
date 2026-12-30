//! The tagged maps grafeo's bindings use for the values JSON has no literal
//! for: `{"$point": {...}}`, `{"$timestamp_us": 1700000000000000}` and the
//! rest. A mirror of grafeo's `tagged_value` and `point_tag`
//! (`crates/bindings/common/src/json.rs`, in no published crate), so every
//! transport reads and writes them exactly as the bindings do.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;

use grafeo_common::types::rdf::Term;
use grafeo_common::types::{Date, Decimal, Duration, Point, Time, Timestamp, ZonedDatetime};
use grafeo_common::{PropertyKey, Value};

/// The key of the tag a point travels in (see [`point_tag`]).
pub const POINT_TAG: &str = "$point";

/// The key of the tag bytes travel in: their standard base64 with padding.
const BYTES_TAG: &str = "$bytes";

/// The key of the tag a float travels in when JSON cannot write it.
const FLOAT_TAG: &str = "$float";

/// The key of the tag an RDF term travels in.
const TERM_TAG: &str = "$term";

/// A point as the tagged map every grafeo binding gives it as:
/// `{"$point": {"crs": "wgs-84", "longitude": 4.9041, "latitude": 52.3676}}`,
/// with `height` in 3D, and `x`, `y` (and `z`) for the Cartesian systems.
#[must_use]
pub fn point_tag(point: &Point) -> Value {
    let keys = if point.crs().is_geographic() {
        ["longitude", "latitude", "height"]
    } else {
        ["x", "y", "z"]
    };
    let coordinates = [Some(point.x()), Some(point.y()), point.z()];
    let content: BTreeMap<PropertyKey, Value> = keys
        .into_iter()
        .zip(coordinates)
        .filter_map(|(key, value)| Some((PropertyKey::new(key), Value::Float64(value?))))
        .chain([(PropertyKey::new("crs"), Value::from(point.crs().name()))])
        .collect();
    let content = Value::Map(Arc::new(content));
    Value::Map(Arc::new(BTreeMap::from([(
        PropertyKey::new(POINT_TAG),
        content,
    )])))
}

/// The value a tagged map stands for: `$timestamp_us` (an integer),
/// `$date`, `$time`, `$duration`, `$zoned_datetime`, `$decimal`, `$bytes`,
/// `$float`, `$term` and `$point`, each as the map's only key. `None` when
/// the map is none of these or its content does not read, so the caller
/// keeps it a map.
#[must_use]
pub fn tagged_value(map: &BTreeMap<PropertyKey, Value>) -> Option<Value> {
    let text = |key: &str| map.get(&PropertyKey::new(key)).and_then(Value::as_str);
    if map.len() != 1 {
        return None;
    }
    if let Some(Value::Map(term)) = map.get(&PropertyKey::new(TERM_TAG))
        && let Some(term) = json_term(term)
    {
        return Some(Value::RdfTerm(Arc::new(term)));
    }
    if let Some(float) = map.get(&PropertyKey::new(FLOAT_TAG)).and_then(tagged_float) {
        return Some(Value::Float64(float));
    }
    if let Some(Value::String(text)) = map.get(&PropertyKey::new(BYTES_TAG))
        && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(text.as_str())
    {
        return Some(Value::Bytes(bytes.into()));
    }
    if let Some(Value::Int64(micros)) = map.get(&PropertyKey::new("$timestamp_us")) {
        return Some(Value::Timestamp(Timestamp::from_micros(*micros)));
    }
    if let Some(d) = text("$date").and_then(Date::parse) {
        return Some(Value::Date(d));
    }
    if let Some(t) = text("$time").and_then(Time::parse_display) {
        return Some(Value::Time(t));
    }
    if let Some(d) = text("$duration").and_then(Duration::parse) {
        return Some(Value::Duration(d));
    }
    if let Some(Ok(d)) = text("$decimal").map(Decimal::parse) {
        return Some(Value::Decimal(d));
    }
    if let Some(zdt) = text("$zoned_datetime").and_then(ZonedDatetime::parse_display) {
        return Some(Value::ZonedDatetime(zdt));
    }
    if let Some(Value::Map(content)) = map.get(&PropertyKey::new(POINT_TAG))
        && let Ok(Some(point)) = Point::from_map(content)
    {
        return Some(Value::Point(point));
    }
    None
}

/// The float a `$float` tag's value stands for: the text `NaN`, `Infinity`
/// or `-Infinity`, or a number, as a number or as its text.
fn tagged_float(value: &Value) -> Option<f64> {
    match value {
        Value::Float64(float) => Some(*float),
        Value::Int64(int) => Some(*int as f64),
        Value::Decimal(decimal) => decimal.to_string().parse().ok(),
        Value::String(text) => match text.as_str() {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            other => other.parse::<f64>().ok().filter(|float| float.is_finite()),
        },
        _ => None,
    }
}

/// The RDF term the content of a `$term` tag stands for: `type` (`uri`,
/// `literal` or `bnode`) and `value`, and for a literal an optional
/// `xml:lang` (kept in lowercase) or `datatype`, and no other key.
fn json_term(map: &BTreeMap<PropertyKey, Value>) -> Option<Term> {
    let text = |key: &str| map.get(&PropertyKey::new(key)).and_then(Value::as_str);
    let known = ["type", "value", "xml:lang", "datatype"];
    if !map.keys().all(|key| known.contains(&key.as_str())) {
        return None;
    }
    let value = text("value")?;
    Some(match text("type")? {
        "uri" if map.len() == 2 => Term::iri(value),
        "bnode" if map.len() == 2 => Term::blank(value),
        "literal" => match (text("xml:lang"), text("datatype")) {
            (Some(lang), None) => Term::lang_literal(value, lang.to_lowercase()),
            (None, Some(datatype)) => Term::typed_literal(value, datatype),
            (None, None) if map.len() == 2 => Term::literal(value),
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use grafeo_common::types::Crs;

    fn map(entries: &[(&str, Value)]) -> BTreeMap<PropertyKey, Value> {
        entries
            .iter()
            .map(|(key, value)| (PropertyKey::new(*key), value.clone()))
            .collect()
    }

    #[test]
    fn point_tags_name_the_coordinates_of_their_system() {
        let point = Point::new(Crs::Wgs84_3d, 6.8652, 45.8326, Some(4805.59)).unwrap();
        let Value::Map(tag) = point_tag(&point) else {
            panic!("a point tag is a map");
        };
        let Some(Value::Map(content)) = tag.get(&PropertyKey::new(POINT_TAG)) else {
            panic!("{tag:?}");
        };
        let keys: Vec<&str> = content.keys().map(PropertyKey::as_str).collect();
        assert_eq!(keys, ["crs", "height", "latitude", "longitude"]);
        assert_eq!(tagged_value(&tag), Some(Value::Point(point)));
    }

    #[test]
    fn a_tag_with_another_key_is_a_map() {
        let point = point_tag(&Point::cartesian(1.0, 2.0).unwrap());
        let Value::Map(tag) = point else {
            panic!("a point tag is a map");
        };
        let mut with_name = (*tag).clone();
        with_name.insert(PropertyKey::new("name"), Value::from("Paris"));
        assert_eq!(tagged_value(&with_name), None);
    }

    /// A result writes an offset with its seconds, and the same text is a parameter.
    #[test]
    fn an_offset_with_seconds_reads_back() {
        for (tag, text) in [
            ("$time", "12:34:56+02:05:59"),
            ("$zoned_datetime", "2024-06-15T12:34:56+02:05:59"),
        ] {
            let read = tagged_value(&map(&[(tag, Value::from(text))]));

            let written = match read {
                Some(Value::Time(time)) => time.to_string(),
                Some(Value::ZonedDatetime(datetime)) => datetime.to_string(),
                other => panic!("{tag} `{text}`: {other:?}"),
            };
            assert_eq!(written, text, "{tag}");
        }
    }

    #[test]
    fn timestamps_read_from_integer_micros_only() {
        assert_eq!(
            tagged_value(&map(&[(
                "$timestamp_us",
                Value::Int64(1_705_314_600_000_000)
            )])),
            Some(Value::Timestamp(Timestamp::from_micros(
                1_705_314_600_000_000
            )))
        );
        assert_eq!(
            tagged_value(&map(&[("$timestamp_us", Value::from("1705314600000000"))])),
            None
        );
    }
}
