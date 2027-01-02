//! Value conversion between `grafeo_common::Value` and `boltr::types::BoltValue`.

use std::collections::HashMap;

use boltr::error::BoltError;
use boltr::types::{BoltDict, BoltValue};
use grafeo_common::PropertyKey;

/// Converts a Grafeo value to a Bolt value.
pub fn grafeo_to_bolt(value: &grafeo_common::Value) -> BoltValue {
    use grafeo_common::Value;
    match value {
        Value::Bool(b) => BoltValue::Boolean(*b),
        Value::Int64(i) => BoltValue::Integer(*i),
        Value::Float64(f) => BoltValue::Float(*f),
        Value::String(s) => BoltValue::String(s.to_string()),
        Value::Bytes(b) => BoltValue::Bytes(b.to_vec()),
        // A TIMESTAMP is grafeo's LOCAL DATETIME: the date and time of day in UTC.
        Value::Timestamp(t) => {
            let micros = t.as_micros();
            BoltValue::LocalDateTime(boltr::types::BoltLocalDateTime {
                seconds: micros.div_euclid(1_000_000),
                nanoseconds: micros.rem_euclid(1_000_000) * 1_000,
            })
        }
        Value::Date(d) => BoltValue::Date(boltr::types::BoltDate {
            days: i64::from(d.as_days()),
        }),
        Value::Time(t) => match t.offset_seconds() {
            Some(off) => BoltValue::Time(boltr::types::BoltTime {
                nanoseconds: t.as_nanos() as i64,
                tz_offset_seconds: i64::from(off),
            }),
            None => BoltValue::LocalTime(boltr::types::BoltLocalTime {
                nanoseconds: t.as_nanos() as i64,
            }),
        },
        Value::Duration(d) => {
            let total_nanos = d.nanos();
            let secs = total_nanos / 1_000_000_000;
            let nanos = total_nanos % 1_000_000_000;
            BoltValue::Duration(boltr::types::BoltDuration {
                months: d.months(),
                days: d.days(),
                seconds: secs,
                nanoseconds: nanos,
            })
        }
        Value::List(items) => BoltValue::List(items.iter().map(grafeo_to_bolt).collect()),
        // Engine emits nodes as `Value::Map { _id, _labels, ...props }` and
        // edges as `Value::Map { _id, _type, _source, _target, ...props }`
        // (see grafeo-core `node_to_map` / `edge_to_map`). Detect those
        // shapes so Bolt clients receive proper Relationship/Node structures
        // instead of a generic dict (issue #341). The edge shape is checked
        // first, and both need `_id`, so a user map or an edge property that
        // happens to be called `_labels` is not mistaken for a node.
        Value::Map(map)
            if map.contains_key(&PropertyKey::new("_id"))
                && map.contains_key(&PropertyKey::new("_type"))
                && map.contains_key(&PropertyKey::new("_source"))
                && map.contains_key(&PropertyKey::new("_target")) =>
        {
            BoltValue::Relationship(value_to_bolt_relationship(value))
        }
        Value::Map(map)
            if map.contains_key(&PropertyKey::new("_id"))
                && map.contains_key(&PropertyKey::new("_labels")) =>
        {
            BoltValue::Node(value_to_bolt_node(value))
        }
        Value::Map(map) => {
            let dict: BoltDict = map
                .iter()
                .map(|(k, v)| (k.to_string(), grafeo_to_bolt(v)))
                .collect();
            BoltValue::Dict(dict)
        }
        Value::Vector(v) => {
            BoltValue::List(v.iter().map(|f| BoltValue::Float(f64::from(*f))).collect())
        }
        // Bolt 5's DateTime counts the seconds of the instant in UTC, not the
        // local wall clock; the offset only says how to show it.
        Value::ZonedDatetime(zdt) => {
            let micros = zdt.as_timestamp().as_micros();
            BoltValue::DateTime(boltr::types::BoltDateTime {
                seconds: micros.div_euclid(1_000_000),
                nanoseconds: micros.rem_euclid(1_000_000) * 1_000,
                tz_offset_seconds: i64::from(zdt.offset_seconds()),
            })
        }
        Value::Path { nodes, edges } => {
            let bolt_nodes: Vec<boltr::types::BoltNode> =
                nodes.iter().map(value_to_bolt_node).collect();
            let bolt_rels: Vec<boltr::types::BoltUnboundRelationship> =
                edges.iter().map(value_to_bolt_rel).collect();
            // For each step its relationship (from 1, negative when the path walks it from its
            // end to its start) and the node it reaches (from 0): 1, 1, -2, 2, 3, 3, ...
            let id = |value: Option<&Value>, key| match value {
                Some(Value::Map(map)) => map.get(&PropertyKey::new(key)).and_then(Value::as_int64),
                _ => None,
            };
            let indices: Vec<i64> = (edges.iter().enumerate())
                .flat_map(|(i, edge)| {
                    let step = (i + 1) as i64;
                    let (from, source) = (id(nodes.get(i), "_id"), id(Some(edge), "_source"));
                    let backwards = from.is_some() && source.is_some() && from != source;
                    [if backwards { -step } else { step }, step]
                })
                .collect();
            BoltValue::Path(boltr::types::BoltPath {
                nodes: bolt_nodes,
                rels: bolt_rels,
                indices,
            })
        }
        Value::GCounter(counters) => {
            // Resolve to the total count for Bolt clients.
            let total: u64 = counters.values().sum();
            BoltValue::Integer(total as i64)
        }
        Value::OnCounter { pos, neg } => {
            // Resolve to the net count for Bolt clients.
            let pos_sum: u64 = pos.values().sum();
            let neg_sum: u64 = neg.values().sum();
            BoltValue::Integer(pos_sum as i64 - neg_sum as i64)
        }
        // Bolt has no decimal type: the exact text, with its scale ("1.50"),
        // as Neo4j sends values it cannot type. A float would round it.
        Value::Decimal(d) => BoltValue::String(d.to_string()),
        // Bolt has no RDF term: a literal of a known XSD type as that value,
        // any other term as its text.
        Value::RdfTerm(term) => grafeo_to_bolt(&term.export_value()),
        // Bolt's own point structures, with the SRID naming the system
        // (4326, 4979, 7203, 9157); x is the longitude for WGS84.
        Value::Point(point) => match point.z() {
            Some(z) => BoltValue::Point3D(boltr::types::BoltPoint3D {
                srid: i64::from(point.srid()),
                x: point.x(),
                y: point.y(),
                z,
            }),
            None => BoltValue::Point2D(boltr::types::BoltPoint2D {
                srid: i64::from(point.srid()),
                x: point.x(),
                y: point.y(),
            }),
        },
        _ => BoltValue::Null,
    }
}

/// Extracts a `BoltNode` from a Grafeo path node value (typically a `Value::Map`).
fn value_to_bolt_node(value: &grafeo_common::Value) -> boltr::types::BoltNode {
    use grafeo_common::Value;
    if let Value::Map(map) = value {
        let id = map
            .iter()
            .find(|(k, _)| k.as_str() == "_id")
            .and_then(|(_, v)| v.as_int64())
            .unwrap_or(0);
        let labels: Vec<String> = map
            .iter()
            .find(|(k, _)| k.as_str() == "_labels")
            .and_then(|(_, v)| {
                if let Value::List(items) = v {
                    Some(
                        items
                            .iter()
                            .filter_map(|i| i.as_str().map(str::to_owned))
                            .collect(),
                    )
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let properties: BoltDict = map
            .iter()
            .filter(|(k, _)| !k.as_str().starts_with('_'))
            .map(|(k, v)| (k.to_string(), grafeo_to_bolt(v)))
            .collect();
        boltr::types::BoltNode {
            id,
            labels,
            properties,
            element_id: format!("0:default:{id}"),
        }
    } else {
        boltr::types::BoltNode {
            id: 0,
            labels: vec![],
            properties: BoltDict::new(),
            element_id: String::new(),
        }
    }
}

/// Extracts a bound `BoltRelationship` from a Grafeo edge map (with
/// `_id`, `_type`, `_source`, `_target`, and properties). Used when an
/// edge appears as a top-level value rather than inside a `Path`, where
/// it must include start/end node IDs.
fn value_to_bolt_relationship(value: &grafeo_common::Value) -> boltr::types::BoltRelationship {
    use grafeo_common::Value;
    if let Value::Map(map) = value {
        let id = map
            .iter()
            .find(|(k, _)| k.as_str() == "_id")
            .and_then(|(_, v)| v.as_int64())
            .unwrap_or(0);
        let start_node_id = map
            .iter()
            .find(|(k, _)| k.as_str() == "_source")
            .and_then(|(_, v)| v.as_int64())
            .unwrap_or(0);
        let end_node_id = map
            .iter()
            .find(|(k, _)| k.as_str() == "_target")
            .and_then(|(_, v)| v.as_int64())
            .unwrap_or(0);
        let rel_type = map
            .iter()
            .find(|(k, _)| k.as_str() == "_type")
            .and_then(|(_, v)| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let properties: BoltDict = map
            .iter()
            .filter(|(k, _)| !k.as_str().starts_with('_'))
            .map(|(k, v)| (k.to_string(), grafeo_to_bolt(v)))
            .collect();
        boltr::types::BoltRelationship {
            id,
            start_node_id,
            end_node_id,
            rel_type,
            properties,
            element_id: format!("0:default:{id}"),
            start_element_id: format!("0:default:{start_node_id}"),
            end_element_id: format!("0:default:{end_node_id}"),
        }
    } else {
        boltr::types::BoltRelationship {
            id: 0,
            start_node_id: 0,
            end_node_id: 0,
            rel_type: String::new(),
            properties: BoltDict::new(),
            element_id: String::new(),
            start_element_id: String::new(),
            end_element_id: String::new(),
        }
    }
}

/// Extracts a `BoltUnboundRelationship` from a Grafeo path edge value.
fn value_to_bolt_rel(value: &grafeo_common::Value) -> boltr::types::BoltUnboundRelationship {
    use grafeo_common::Value;
    if let Value::Map(map) = value {
        let id = map
            .iter()
            .find(|(k, _)| k.as_str() == "_id")
            .and_then(|(_, v)| v.as_int64())
            .unwrap_or(0);
        let rel_type = map
            .iter()
            .find(|(k, _)| k.as_str() == "_type")
            .and_then(|(_, v)| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let properties: BoltDict = map
            .iter()
            .filter(|(k, _)| !k.as_str().starts_with('_'))
            .map(|(k, v)| (k.to_string(), grafeo_to_bolt(v)))
            .collect();
        boltr::types::BoltUnboundRelationship {
            id,
            rel_type,
            properties,
            element_id: format!("0:default:{id}"),
        }
    } else {
        boltr::types::BoltUnboundRelationship {
            id: 0,
            rel_type: String::new(),
            properties: BoltDict::new(),
            element_id: String::new(),
        }
    }
}

/// Converts a Bolt value to a Grafeo value. The error describes the value,
/// or the element of a list or map, that grafeo cannot represent.
fn bolt_to_grafeo(value: &BoltValue) -> Result<grafeo_common::Value, String> {
    use grafeo_common::Value;
    let converted = match value {
        BoltValue::Null => Some(Value::Null),
        BoltValue::Boolean(b) => Some(Value::Bool(*b)),
        BoltValue::Integer(i) => Some(Value::Int64(*i)),
        BoltValue::Float(f) => Some(Value::Float64(*f)),
        BoltValue::String(s) => Some(Value::String(s.as_str().into())),
        BoltValue::Bytes(b) => Some(Value::Bytes(b.clone().into())),
        BoltValue::List(items) => {
            let converted = items
                .iter()
                .map(bolt_to_grafeo)
                .collect::<Result<Vec<_>, _>>()?;
            Some(Value::List(converted.into()))
        }
        BoltValue::Dict(dict) => {
            let map = dict
                .iter()
                .map(|(k, v)| {
                    Ok((
                        grafeo_common::PropertyKey::new(k.as_str()),
                        bolt_to_grafeo(v)?,
                    ))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>, String>>()?;
            Some(Value::Map(std::sync::Arc::new(map)))
        }
        BoltValue::Date(d) => i32::try_from(d.days)
            .ok()
            .map(|days| Value::Date(grafeo_common::types::Date::from_days(days))),
        BoltValue::Time(t) => grafeo_common::types::Time::from_nanos(t.nanoseconds as u64)
            .zip(utc_offset(t.tz_offset_seconds))
            .map(|(time, offset)| Value::Time(time.with_offset(offset))),
        BoltValue::LocalTime(t) => {
            grafeo_common::types::Time::from_nanos(t.nanoseconds as u64).map(Value::Time)
        }
        BoltValue::Duration(d) => d
            .seconds
            .checked_mul(1_000_000_000)
            .and_then(|nanos| nanos.checked_add(d.nanoseconds))
            .map(|nanos| {
                Value::Duration(grafeo_common::types::Duration::new(d.months, d.days, nanos))
            }),
        BoltValue::LocalDateTime(dt) => epoch_micros(dt.seconds, dt.nanoseconds)
            .map(|micros| Value::Timestamp(grafeo_common::types::Timestamp::from_micros(micros))),
        BoltValue::DateTime(dt) => zoned(dt.seconds, dt.nanoseconds, dt.tz_offset_seconds),
        // Without a time zone database only UTC's own names have a known offset.
        BoltValue::DateTimeZoneId(dt) => match dt.tz_id.as_str() {
            "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Z" => zoned(dt.seconds, dt.nanoseconds, 0),
            zone => {
                return Err(format!(
                    "a DateTime in time zone '{zone}' (grafeo keeps a UTC offset, not a zone)"
                ));
            }
        },
        BoltValue::Point2D(p) => bolt_point(p.srid, p.x, p.y, None),
        BoltValue::Point3D(p) => bolt_point(p.srid, p.x, p.y, Some(p.z)),
        BoltValue::Node(_) => return Err("a Node".to_string()),
        BoltValue::Relationship(_) | BoltValue::UnboundRelationship(_) => {
            return Err("a Relationship".to_string());
        }
        BoltValue::Path(_) => return Err("a Path".to_string()),
    };
    converted.ok_or_else(|| value.to_string())
}

/// Microseconds since the epoch from Bolt's seconds and nanoseconds; `None`
/// past what a timestamp holds, or for nanoseconds outside a second.
fn epoch_micros(seconds: i64, nanoseconds: i64) -> Option<i64> {
    if !(0..1_000_000_000).contains(&nanoseconds) {
        return None;
    }
    seconds
        .checked_mul(1_000_000)?
        .checked_add(nanoseconds / 1_000)
}

/// A UTC offset in seconds as grafeo keeps it: at most 18 hours either way.
fn utc_offset(seconds: i64) -> Option<i32> {
    i32::try_from(seconds)
        .ok()
        .filter(|offset| offset.unsigned_abs() <= 18 * 3600)
}

/// The zoned datetime of a Bolt 5 DateTime (UTC seconds and an offset);
/// `None` past a timestamp's range, its local time included, or for an
/// offset beyond 18 hours.
fn zoned(seconds: i64, nanoseconds: i64, offset_seconds: i64) -> Option<grafeo_common::Value> {
    use grafeo_common::types::{Timestamp, ZonedDatetime};
    let offset = utc_offset(offset_seconds)?;
    let micros = epoch_micros(seconds, nanoseconds)?;
    // grafeo adds the offset to show the local time
    micros.checked_add(i64::from(offset) * 1_000_000)?;
    Some(grafeo_common::Value::ZonedDatetime(
        ZonedDatetime::from_timestamp_offset(Timestamp::from_micros(micros), offset),
    ))
}

/// The point a Bolt point structure stands for; `None` for an SRID grafeo
/// does not know or coordinates its system refuses.
fn bolt_point(srid: i64, x: f64, y: f64, z: Option<f64>) -> Option<grafeo_common::Value> {
    use grafeo_common::types::{Crs, Point};
    let crs = Crs::from_srid(srid)?;
    Point::new(crs, x, y, z)
        .ok()
        .map(grafeo_common::Value::Point)
}

/// Converts a Bolt value to a Grafeo value, returning `Null` for unsupported types.
#[allow(dead_code)]
pub fn bolt_to_grafeo_common(value: &BoltValue) -> grafeo_common::Value {
    bolt_to_grafeo(value).unwrap_or(grafeo_common::Value::Null)
}

/// Converts a map of Bolt parameter values to Grafeo values. A value grafeo
/// cannot represent is a client error naming the parameter: dropping it left
/// the statement failing with a misleading `Missing parameter`.
pub fn convert_params(
    params: &HashMap<String, BoltValue>,
) -> Result<HashMap<String, grafeo_common::Value>, BoltError> {
    params
        .iter()
        .map(|(name, value)| {
            let converted = bolt_to_grafeo(value).map_err(|what| BoltError::Query {
                code: boltr::status::REQUEST_INVALID.to_string(),
                message: format!("parameter ${name} holds {what}, which grafeo cannot represent"),
            })?;
            Ok((name.clone(), converted))
        })
        .collect()
}

/// Neo4j's `stats` dict for a PULL summary: the non-zero write counters under
/// their Bolt names, plus `contains-updates`. Drivers expose it as
/// `summary.counters`.
pub fn write_stats(written: &grafeo_service::types::WriteCountersInfo) -> BoltDict {
    let mut stats: BoltDict = written
        .non_zero_bolt()
        .into_iter()
        .map(|(name, value)| (name.to_string(), BoltValue::Integer(value)))
        .collect();
    stats.insert("contains-updates".to_string(), BoltValue::Boolean(true));
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grafeo_to_bolt_primitives() {
        assert_eq!(grafeo_to_bolt(&grafeo_common::Value::Null), BoltValue::Null);
        assert_eq!(
            grafeo_to_bolt(&grafeo_common::Value::Bool(true)),
            BoltValue::Boolean(true),
        );
        assert_eq!(
            grafeo_to_bolt(&grafeo_common::Value::Int64(42)),
            BoltValue::Integer(42),
        );
        assert_eq!(
            grafeo_to_bolt(&grafeo_common::Value::Float64(1.23)),
            BoltValue::Float(1.23),
        );
    }

    #[test]
    fn grafeo_to_bolt_string() {
        let val = grafeo_common::Value::String("hello".into());
        assert_eq!(grafeo_to_bolt(&val), BoltValue::String("hello".into()));
    }

    #[test]
    fn grafeo_to_bolt_vector() {
        let val = grafeo_common::Value::Vector(vec![1.0f32, 2.0, 3.0].into());
        let bolt = grafeo_to_bolt(&val);
        assert_eq!(
            bolt,
            BoltValue::List(vec![
                BoltValue::Float(1.0),
                BoltValue::Float(2.0),
                BoltValue::Float(3.0),
            ]),
        );
    }

    #[test]
    fn bolt_to_grafeo_roundtrip() {
        let bolt = BoltValue::String("test".into());
        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        assert_eq!(grafeo, grafeo_common::Value::String("test".into()));

        let bolt = BoltValue::Integer(99);
        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        assert_eq!(grafeo, grafeo_common::Value::Int64(99));
    }

    #[test]
    fn bolt_to_grafeo_refuses_a_node() {
        // Graph structures are results, not parameter values
        let bolt = BoltValue::Node(boltr::types::BoltNode {
            id: 1,
            labels: vec![],
            properties: BoltDict::new(),
            element_id: String::new(),
        });
        assert!(bolt_to_grafeo(&bolt).is_err());
    }

    #[test]
    fn bolt_to_grafeo_date_roundtrip() {
        let bolt = BoltValue::Date(boltr::types::BoltDate { days: 100 });
        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        assert!(matches!(grafeo, grafeo_common::Value::Date(_)));
    }

    #[test]
    fn temporal_round_trip_date() {
        let date = grafeo_common::types::Date::from_ymd(2024, 6, 15).unwrap();
        let bolt = grafeo_to_bolt(&grafeo_common::Value::Date(date));
        let BoltValue::Date(d) = &bolt else {
            panic!("expected BoltValue::Date");
        };
        assert_eq!(d.days, i64::from(date.as_days()));

        // Round-trip back
        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        assert_eq!(grafeo, grafeo_common::Value::Date(date));
    }

    #[test]
    fn temporal_round_trip_local_time() {
        let time = grafeo_common::types::Time::from_hms_nano(14, 30, 45, 0).unwrap();
        let bolt = grafeo_to_bolt(&grafeo_common::Value::Time(time));
        let BoltValue::LocalTime(lt) = &bolt else {
            panic!("expected BoltValue::LocalTime, got {bolt:?}");
        };
        assert_eq!(lt.nanoseconds, time.as_nanos() as i64);

        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        if let grafeo_common::Value::Time(t) = grafeo {
            assert_eq!((t.hour(), t.minute(), t.second()), (14, 30, 45));
            assert!(t.offset_seconds().is_none());
        } else {
            panic!("expected Value::Time");
        }
    }

    #[test]
    fn temporal_round_trip_zoned_time() {
        let time = grafeo_common::types::Time::from_hms(10, 0, 0)
            .unwrap()
            .with_offset(3600); // +01:00
        let bolt = grafeo_to_bolt(&grafeo_common::Value::Time(time));
        let BoltValue::Time(bt) = &bolt else {
            panic!("expected BoltValue::Time, got {bolt:?}");
        };
        assert_eq!(bt.tz_offset_seconds, 3600);

        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        if let grafeo_common::Value::Time(t) = grafeo {
            assert_eq!(t.offset_seconds(), Some(3600));
        } else {
            panic!("expected Value::Time");
        }
    }

    #[test]
    fn temporal_round_trip_duration() {
        let dur = grafeo_common::types::Duration::new(2, 10, 500_000_000);
        let bolt = grafeo_to_bolt(&grafeo_common::Value::Duration(dur));
        let BoltValue::Duration(bd) = &bolt else {
            panic!("expected BoltValue::Duration");
        };
        assert_eq!(bd.months, 2);
        assert_eq!(bd.days, 10);
        // 500_000_000 nanos = 0 seconds + 500_000_000 nanos
        assert_eq!(bd.seconds, 0);
        assert_eq!(bd.nanoseconds, 500_000_000);

        // Round-trip back
        let grafeo = bolt_to_grafeo(&bolt).unwrap();
        if let grafeo_common::Value::Duration(rt) = grafeo {
            assert_eq!((rt.months(), rt.days(), rt.nanos()), (2, 10, 500_000_000));
        } else {
            panic!("expected Value::Duration");
        }
    }

    /// The seconds are the instant's in UTC (Bolt 5); they used to be the
    /// local wall clock's, so drivers showed 10:30+05:30 as 16:00+05:30.
    #[test]
    fn zoned_datetime_encodes_to_bolt_datetime() {
        use boltr::types::BoltDateTime;
        let bolt = |text| {
            let zdt = grafeo_common::types::ZonedDatetime::parse(text).unwrap();
            grafeo_to_bolt(&grafeo_common::Value::ZonedDatetime(zdt))
        };
        for (text, seconds, nanoseconds, tz_offset_seconds) in [
            // 05:00 UTC
            ("2024-06-15T10:30:00+05:30", 1_718_427_600, 0, 19_800),
            // 18:30 UTC
            ("2024-06-15T10:30:00-08:00", 1_718_476_200, 0, -28_800),
            // Before the epoch the nanoseconds stay within the second.
            ("1969-12-31T23:59:59.5+00:00", -1, 500_000_000, 0),
        ] {
            assert_eq!(
                bolt(text),
                BoltValue::DateTime(BoltDateTime {
                    seconds,
                    nanoseconds,
                    tz_offset_seconds,
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn path_encodes_as_bolt_path() {
        use std::sync::Arc;
        // Build a minimal path with map-based nodes and edges
        let node1 = grafeo_common::Value::Map(Arc::new(
            [(
                grafeo_common::PropertyKey::new("_id"),
                grafeo_common::Value::Int64(1),
            )]
            .into(),
        ));
        let node2 = grafeo_common::Value::Map(Arc::new(
            [(
                grafeo_common::PropertyKey::new("_id"),
                grafeo_common::Value::Int64(2),
            )]
            .into(),
        ));
        let edge = grafeo_common::Value::Map(Arc::new(
            [
                (
                    grafeo_common::PropertyKey::new("_id"),
                    grafeo_common::Value::Int64(10),
                ),
                (
                    grafeo_common::PropertyKey::new("_type"),
                    grafeo_common::Value::String("KNOWS".into()),
                ),
            ]
            .into(),
        ));
        let path = grafeo_common::Value::Path {
            nodes: vec![node1, node2].into(),
            edges: vec![edge].into(),
        };
        let bolt = grafeo_to_bolt(&path);
        let BoltValue::Path(bp) = &bolt else {
            panic!("expected BoltValue::Path, got {bolt:?}");
        };
        assert_eq!(bp.nodes.len(), 2);
        assert_eq!(bp.rels.len(), 1);
        assert_eq!(bp.rels[0].rel_type, "KNOWS");
        assert_eq!(bp.nodes[0].id, 1);
        assert_eq!(bp.nodes[1].id, 2);
    }

    #[test]
    fn grafeo_to_bolt_bytes() {
        let val = grafeo_common::Value::Bytes(vec![0xDE, 0xAD].into());
        assert_eq!(grafeo_to_bolt(&val), BoltValue::Bytes(vec![0xDE, 0xAD]));
    }

    #[test]
    fn grafeo_to_bolt_list() {
        let val = grafeo_common::Value::List(
            vec![
                grafeo_common::Value::Int64(1),
                grafeo_common::Value::String("two".into()),
            ]
            .into(),
        );
        let bolt = grafeo_to_bolt(&val);
        assert_eq!(
            bolt,
            BoltValue::List(vec![BoltValue::Integer(1), BoltValue::String("two".into())]),
        );
    }

    #[test]
    fn grafeo_to_bolt_map() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([(
            grafeo_common::PropertyKey::new("key"),
            grafeo_common::Value::Int64(42),
        )]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        let bolt = grafeo_to_bolt(&val);
        let BoltValue::Dict(dict) = &bolt else {
            panic!("expected BoltValue::Dict, got {bolt:?}");
        };
        assert_eq!(dict.get("key"), Some(&BoltValue::Integer(42)));
    }

    // Regression test for issue #341: a map shaped like a node (containing
    // `_id` + `_labels`) must encode as BoltValue::Node, not BoltValue::Dict,
    // so Bolt clients receive a Node structure (tag 0x4E) per the protocol.
    #[test]
    fn node_shaped_map_encodes_as_bolt_node() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([
            (
                grafeo_common::PropertyKey::new("_id"),
                grafeo_common::Value::Int64(2),
            ),
            (
                grafeo_common::PropertyKey::new("_labels"),
                grafeo_common::Value::List(
                    vec![grafeo_common::Value::String("Test".into())].into(),
                ),
            ),
            (
                grafeo_common::PropertyKey::new("name"),
                grafeo_common::Value::String("Transaction Test".into()),
            ),
        ]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        let BoltValue::Node(node) = grafeo_to_bolt(&val) else {
            panic!("expected BoltValue::Node");
        };
        assert_eq!(node.id, 2);
        assert_eq!(node.labels, vec!["Test"]);
        assert_eq!(
            node.properties.get("name"),
            Some(&BoltValue::String("Transaction Test".into()))
        );
        assert!(!node.properties.contains_key("_id"));
        assert!(!node.properties.contains_key("_labels"));
    }

    // Regression test for issue #341: a map shaped like an edge (containing
    // `_id` + `_type` + `_source` + `_target`) must encode as
    // BoltValue::Relationship, not BoltValue::Dict.
    #[test]
    fn edge_shaped_map_encodes_as_bolt_relationship() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([
            (
                grafeo_common::PropertyKey::new("_id"),
                grafeo_common::Value::Int64(10),
            ),
            (
                grafeo_common::PropertyKey::new("_type"),
                grafeo_common::Value::String("KNOWS".into()),
            ),
            (
                grafeo_common::PropertyKey::new("_source"),
                grafeo_common::Value::Int64(1),
            ),
            (
                grafeo_common::PropertyKey::new("_target"),
                grafeo_common::Value::Int64(2),
            ),
            (
                grafeo_common::PropertyKey::new("since"),
                grafeo_common::Value::Int64(2020),
            ),
        ]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        let BoltValue::Relationship(rel) = grafeo_to_bolt(&val) else {
            panic!("expected BoltValue::Relationship");
        };
        assert_eq!(rel.id, 10);
        assert_eq!(rel.start_node_id, 1);
        assert_eq!(rel.end_node_id, 2);
        assert_eq!(rel.rel_type, "KNOWS");
        assert_eq!(rel.properties.get("since"), Some(&BoltValue::Integer(2020)));
        assert!(!rel.properties.contains_key("_id"));
        assert!(!rel.properties.contains_key("_type"));
    }

    // Plain maps without the synthetic node/edge metadata keys still encode
    // as Dict, so user data shaped like `{ name: 'x' }` is unaffected.
    #[test]
    fn plain_map_without_meta_keys_stays_dict() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([(
            grafeo_common::PropertyKey::new("name"),
            grafeo_common::Value::String("hello".into()),
        )]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        assert!(matches!(grafeo_to_bolt(&val), BoltValue::Dict(_)));
    }

    #[test]
    fn grafeo_to_bolt_gcounter() {
        use std::sync::Arc;
        let mut counts = HashMap::new();
        counts.insert("a".to_string(), 10u64);
        counts.insert("b".to_string(), 5u64);
        let val = grafeo_common::Value::GCounter(Arc::new(counts));
        assert_eq!(grafeo_to_bolt(&val), BoltValue::Integer(15));
    }

    #[test]
    fn grafeo_to_bolt_on_counter() {
        use std::sync::Arc;
        let mut pos = HashMap::new();
        pos.insert("a".to_string(), 10u64);
        let mut neg = HashMap::new();
        neg.insert("a".to_string(), 3u64);
        let val = grafeo_common::Value::OnCounter {
            pos: Arc::new(pos),
            neg: Arc::new(neg),
        };
        assert_eq!(grafeo_to_bolt(&val), BoltValue::Integer(7));
    }

    #[test]
    fn bolt_to_grafeo_null() {
        let result = bolt_to_grafeo(&BoltValue::Null).unwrap();
        assert_eq!(result, grafeo_common::Value::Null);
    }

    #[test]
    fn bolt_to_grafeo_bool() {
        let result = bolt_to_grafeo(&BoltValue::Boolean(false)).unwrap();
        assert_eq!(result, grafeo_common::Value::Bool(false));
    }

    #[test]
    fn bolt_to_grafeo_integer() {
        let result = bolt_to_grafeo(&BoltValue::Integer(-7)).unwrap();
        assert_eq!(result, grafeo_common::Value::Int64(-7));
    }

    #[test]
    fn bolt_to_grafeo_float() {
        let result = bolt_to_grafeo(&BoltValue::Float(1.23)).unwrap();
        assert_eq!(result, grafeo_common::Value::Float64(1.23));
    }

    #[test]
    fn bolt_to_grafeo_bytes() {
        let result = bolt_to_grafeo(&BoltValue::Bytes(vec![0xCA, 0xFE])).unwrap();
        assert_eq!(result, grafeo_common::Value::Bytes(vec![0xCA, 0xFE].into()));
    }

    #[test]
    fn bolt_to_grafeo_list() {
        let bolt = BoltValue::List(vec![BoltValue::Integer(1), BoltValue::Integer(2)]);
        let result = bolt_to_grafeo(&bolt).unwrap();
        assert_eq!(
            result,
            grafeo_common::Value::List(
                vec![
                    grafeo_common::Value::Int64(1),
                    grafeo_common::Value::Int64(2)
                ]
                .into()
            ),
        );
    }

    #[test]
    fn bolt_to_grafeo_dict() {
        let dict: BoltDict = vec![("x".to_string(), BoltValue::Integer(5))]
            .into_iter()
            .collect();
        let bolt = BoltValue::Dict(dict);
        let result = bolt_to_grafeo(&bolt).unwrap();
        if let grafeo_common::Value::Map(map) = result {
            assert_eq!(
                map.get(&grafeo_common::PropertyKey::new("x")),
                Some(&grafeo_common::Value::Int64(5))
            );
        } else {
            panic!("expected Value::Map");
        }
    }

    #[test]
    fn bolt_to_grafeo_refuses_graph_structures() {
        // Node, Relationship, Path are not supported as parameters
        let node = BoltValue::Node(boltr::types::BoltNode {
            id: 1,
            labels: vec![],
            properties: BoltDict::new(),
            element_id: String::new(),
        });
        assert!(bolt_to_grafeo(&node).is_err());
    }

    /// A value grafeo cannot represent, alone or inside a list or map, is a
    /// client error naming the parameter; it used to be dropped silently.
    #[test]
    fn convert_params_refuses_what_grafeo_cannot_represent() {
        let node = BoltValue::Node(boltr::types::BoltNode {
            id: 1,
            labels: vec![],
            properties: BoltDict::new(),
            element_id: String::new(),
        });
        let amsterdam = BoltValue::DateTimeZoneId(boltr::types::BoltDateTimeZoneId {
            seconds: 0,
            nanoseconds: 0,
            tz_id: "Europe/Amsterdam".to_string(),
        });
        for (value, what) in [
            (node.clone(), "a Node"),
            (BoltValue::List(vec![BoltValue::Integer(1), node]), "a Node"),
            (
                BoltValue::Dict(BoltDict::from([("when".to_string(), amsterdam)])),
                "time zone 'Europe/Amsterdam'",
            ),
            (
                BoltValue::Duration(boltr::types::BoltDuration {
                    months: 0,
                    days: 0,
                    seconds: i64::MAX,
                    nanoseconds: 0,
                }),
                "duration(",
            ),
        ] {
            let params = HashMap::from([
                ("good".to_string(), BoltValue::Integer(1)),
                ("bad".to_string(), value),
            ]);
            match convert_params(&params) {
                Err(BoltError::Query { code, message }) => {
                    assert_eq!(code, "Neo.ClientError.Request.Invalid");
                    assert!(message.contains("parameter $bad holds "), "{message}");
                    assert!(message.contains(what), "{message}");
                }
                other => panic!("expected a client error, got {other:?}"),
            }
        }
    }

    /// A Bolt 5 DateTime (UTC seconds and an offset) is a zoned datetime and
    /// goes back out unchanged; a zone id is one only for UTC's own names.
    #[test]
    fn zoned_datetimes_round_trip() {
        use boltr::types::{BoltDateTime, BoltDateTimeZoneId};
        let datetime = |seconds, tz_offset_seconds| {
            BoltValue::DateTime(BoltDateTime {
                seconds,
                nanoseconds: 123_456_000,
                tz_offset_seconds,
            })
        };
        for (bolt, text) in [
            (
                datetime(1_718_427_600, 19_800),
                "2024-06-15T10:30:00.123456+05:30",
            ),
            (
                datetime(1_718_476_200, -28_800),
                "2024-06-15T10:30:00.123456-08:00",
            ),
        ] {
            let value = bolt_to_grafeo(&bolt).unwrap();
            let grafeo_common::Value::ZonedDatetime(zdt) = value else {
                panic!("expected a zoned datetime, got {value:?}");
            };
            // The text carries the offset; equality alone compares instants.
            assert_eq!(zdt.to_string(), text);
            assert_eq!(grafeo_to_bolt(&value), bolt);
        }

        let utc = BoltValue::DateTimeZoneId(BoltDateTimeZoneId {
            seconds: 1_718_427_600,
            nanoseconds: 0,
            tz_id: "UTC".to_string(),
        });
        assert_eq!(
            bolt_to_grafeo(&utc).map(|v| v.to_string()),
            Ok("2024-06-15T05:00:00Z".to_string())
        );
        // An offset beyond 18 hours is no offset, also one no i32 can negate,
        // and the local time must fit a timestamp as well.
        assert!(bolt_to_grafeo(&datetime(0, 19 * 3600)).is_err());
        assert!(bolt_to_grafeo(&datetime(0, i64::from(i32::MIN))).is_err());
        assert!(bolt_to_grafeo(&datetime(i64::MAX / 1_000_000, 18 * 3600)).is_err());
    }

    #[test]
    fn timestamps_round_trip_as_local_datetimes() {
        use grafeo_common::types::Timestamp;
        let ts = grafeo_common::Value::Timestamp(Timestamp::from_micros(1_705_314_600_123_456));
        let bolt = grafeo_to_bolt(&ts);
        assert_eq!(
            bolt,
            BoltValue::LocalDateTime(boltr::types::BoltLocalDateTime {
                seconds: 1_705_314_600,
                nanoseconds: 123_456_000,
            })
        );
        assert_eq!(bolt_to_grafeo(&bolt), Ok(ts));
        // Before the epoch the nanoseconds stay within the second.
        let before = grafeo_common::Value::Timestamp(Timestamp::from_micros(-1));
        let bolt = grafeo_to_bolt(&before);
        assert_eq!(
            bolt,
            BoltValue::LocalDateTime(boltr::types::BoltLocalDateTime {
                seconds: -1,
                nanoseconds: 999_999_000,
            })
        );
        assert_eq!(bolt_to_grafeo(&bolt), Ok(before));
        // Seconds no timestamp holds are refused, not wrapped, and nanoseconds
        // outside a second are refused, not carried into the seconds.
        for (seconds, nanoseconds) in [(i64::MAX, 0), (0, 1_000_000_000), (0, -1)] {
            let bolt = BoltValue::LocalDateTime(boltr::types::BoltLocalDateTime {
                seconds,
                nanoseconds,
            });
            assert!(
                bolt_to_grafeo(&bolt).is_err(),
                "{seconds} s {nanoseconds} ns"
            );
        }
    }

    #[test]
    fn points_round_trip_as_bolt_points() {
        use grafeo_common::types::{Crs, Point};
        let point = |crs, x, y, z| grafeo_common::Value::Point(Point::new(crs, x, y, z).unwrap());
        for (value, bolt) in [
            (
                point(Crs::Wgs84, 4.9041, 52.3676, None),
                BoltValue::Point2D(boltr::types::BoltPoint2D {
                    srid: 4326,
                    x: 4.9041,
                    y: 52.3676,
                }),
            ),
            (
                point(Crs::Wgs84_3d, 6.8652, 45.8326, Some(4805.59)),
                BoltValue::Point3D(boltr::types::BoltPoint3D {
                    srid: 4979,
                    x: 6.8652,
                    y: 45.8326,
                    z: 4805.59,
                }),
            ),
            (
                point(Crs::Cartesian, 3.0, -0.5, None),
                BoltValue::Point2D(boltr::types::BoltPoint2D {
                    srid: 7203,
                    x: 3.0,
                    y: -0.5,
                }),
            ),
            (
                point(Crs::Cartesian3d, 0.1, 0.2, Some(0.3)),
                BoltValue::Point3D(boltr::types::BoltPoint3D {
                    srid: 9157,
                    x: 0.1,
                    y: 0.2,
                    z: 0.3,
                }),
            ),
        ] {
            assert_eq!(grafeo_to_bolt(&value), bolt, "{value}");
            assert_eq!(bolt_to_grafeo(&bolt), Ok(value));
        }
        // An unknown SRID, a 2D structure for a 3D system and a latitude out
        // of range are no points.
        for refused in [
            BoltValue::Point2D(boltr::types::BoltPoint2D {
                srid: 1234,
                x: 0.0,
                y: 0.0,
            }),
            BoltValue::Point2D(boltr::types::BoltPoint2D {
                srid: 4979,
                x: 0.0,
                y: 0.0,
            }),
            BoltValue::Point2D(boltr::types::BoltPoint2D {
                srid: 4326,
                x: 0.0,
                y: 95.0,
            }),
        ] {
            assert!(bolt_to_grafeo(&refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn convert_params_empty() {
        let params = HashMap::new();
        let result = convert_params(&params).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn convert_params_includes_temporal() {
        let mut params = HashMap::new();
        params.insert("name".into(), BoltValue::String("Alice".into()));
        params.insert(
            "date".into(),
            BoltValue::Date(boltr::types::BoltDate { days: 1 }),
        );

        let result = convert_params(&params).unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.contains_key("name"));
        assert!(result.contains_key("date"));
    }

    #[test]
    fn write_stats_uses_neo4j_counter_names() {
        let written = grafeo_service::types::WriteCountersInfo {
            nodes_created: 2,
            edges_created: 1,
            labels_added: 2,
            ..Default::default()
        };
        let stats = write_stats(&written);
        assert_eq!(stats.get("nodes-created"), Some(&BoltValue::Integer(2)));
        assert_eq!(
            stats.get("relationships-created"),
            Some(&BoltValue::Integer(1))
        );
        assert_eq!(stats.get("labels-added"), Some(&BoltValue::Integer(2)));
        assert_eq!(
            stats.get("contains-updates"),
            Some(&BoltValue::Boolean(true))
        );
        assert!(!stats.contains_key("nodes-deleted"));
    }

    #[test]
    fn write_stats_saturates_huge_counters() {
        let written = grafeo_service::types::WriteCountersInfo {
            properties_set: u64::MAX,
            ..Default::default()
        };
        assert_eq!(
            write_stats(&written).get("properties-set"),
            Some(&BoltValue::Integer(i64::MAX))
        );
    }

    // PR #69 review: `_labels` alone does not make a node.
    #[test]
    fn map_with_labels_key_but_no_id_stays_dict() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([
            (
                grafeo_common::PropertyKey::new("_labels"),
                grafeo_common::Value::List(vec![grafeo_common::Value::String("X".into())].into()),
            ),
            (
                grafeo_common::PropertyKey::new("name"),
                grafeo_common::Value::String("n".into()),
            ),
        ]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        assert!(matches!(grafeo_to_bolt(&val), BoltValue::Dict(_)));
    }

    // PR #69 review: an edge with a `_labels` property is still an edge.
    #[test]
    fn edge_shaped_map_with_labels_property_encodes_as_relationship() {
        use std::sync::Arc;
        let map = std::collections::BTreeMap::from([
            (
                grafeo_common::PropertyKey::new("_id"),
                grafeo_common::Value::Int64(10),
            ),
            (
                grafeo_common::PropertyKey::new("_type"),
                grafeo_common::Value::String("KNOWS".into()),
            ),
            (
                grafeo_common::PropertyKey::new("_source"),
                grafeo_common::Value::Int64(1),
            ),
            (
                grafeo_common::PropertyKey::new("_target"),
                grafeo_common::Value::Int64(2),
            ),
            (
                grafeo_common::PropertyKey::new("_labels"),
                grafeo_common::Value::List(vec![grafeo_common::Value::String("X".into())].into()),
            ),
        ]);
        let val = grafeo_common::Value::Map(Arc::new(map));
        assert!(matches!(grafeo_to_bolt(&val), BoltValue::Relationship(_)));
    }
}
