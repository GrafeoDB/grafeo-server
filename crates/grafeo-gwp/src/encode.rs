//! Value conversion: grafeo_common::Value <-> gwp::Value

use std::collections::HashMap;

use gwp::error::GqlError;
use gwp::types::Value as GwpValue;

use grafeo_common::types::Time;
use grafeo_service::tagged::{point_tag, tagged_value};

/// Converts a grafeo-engine `Value` to a GWP `Value`; `None` for a duration
/// whose days and time are more nanoseconds than GWP's INT64 holds (about
/// 292 years), and for a value that holds one.
pub fn grafeo_to_gwp(value: &grafeo_common::Value) -> Option<GwpValue> {
    use grafeo_common::Value;
    Some(match value {
        Value::Bool(b) => GwpValue::Boolean(*b),
        Value::Int64(i) => GwpValue::Integer(*i),
        Value::Float64(f) => GwpValue::Float(*f),
        Value::String(s) => GwpValue::String(s.to_string()),
        Value::Bytes(b) => GwpValue::Bytes(b.to_vec()),
        // A TIMESTAMP is grafeo's LOCAL DATETIME: the date and time of day in UTC.
        Value::Timestamp(t) => {
            let (date, time) = (t.to_date(), t.to_time());
            GwpValue::LocalDateTime(gwp::types::LocalDateTime {
                date: gwp::types::Date {
                    year: date.year(),
                    month: date.month(),
                    day: date.day(),
                },
                time: gwp::types::LocalTime {
                    hour: time.hour(),
                    minute: time.minute(),
                    second: time.second(),
                    nanosecond: time.nanosecond(),
                },
            })
        }
        Value::Date(d) => GwpValue::Date(gwp::types::Date {
            year: d.year(),
            month: d.month(),
            day: d.day(),
        }),
        Value::Time(t) => match t.offset_seconds() {
            Some(offset) => {
                let t = with_whole_minutes(*t, offset);
                GwpValue::ZonedTime(gwp::types::ZonedTime {
                    time: local_time(t),
                    offset_minutes: offset / 60,
                })
            }
            None => GwpValue::LocalTime(local_time(*t)),
        },
        Value::Duration(d) => GwpValue::Duration(gwp::types::Duration {
            months: d.months(),
            nanoseconds: i64::try_from(
                i128::from(d.days()) * 86_400_000_000_000 + i128::from(d.nanos()),
            )
            .ok()?,
        }),
        Value::ZonedDatetime(zdt) => {
            // GWP has no seconds in an offset, so they go into the local time: the instant stays.
            let offset_minutes = zdt.offset_seconds() / 60;
            let zdt = grafeo_common::types::ZonedDatetime::from_timestamp_offset(
                zdt.as_timestamp(),
                offset_minutes * 60,
            );
            let local_date = zdt.to_local_date();
            GwpValue::ZonedDateTime(gwp::types::ZonedDateTime {
                date: gwp::types::Date {
                    year: local_date.year(),
                    month: local_date.month(),
                    day: local_date.day(),
                },
                time: local_time(zdt.to_local_time()),
                offset_minutes,
            })
        }
        Value::List(items) => {
            GwpValue::List(items.iter().map(grafeo_to_gwp).collect::<Option<_>>()?)
        }
        Value::Map(map) => {
            let fields: Vec<gwp::types::Field> = map
                .iter()
                .map(|(k, v)| {
                    Some(gwp::types::Field {
                        name: k.to_string(),
                        value: grafeo_to_gwp(v)?,
                    })
                })
                .collect::<Option<_>>()?;
            GwpValue::Record(gwp::types::Record { fields })
        }
        Value::Vector(v) => {
            GwpValue::List(v.iter().map(|f| GwpValue::Float(f64::from(*f))).collect())
        }
        Value::Path { nodes, edges } => {
            let fields = vec![
                gwp::types::Field {
                    name: "nodes".to_string(),
                    value: GwpValue::List(nodes.iter().map(grafeo_to_gwp).collect::<Option<_>>()?),
                },
                gwp::types::Field {
                    name: "edges".to_string(),
                    value: GwpValue::List(edges.iter().map(grafeo_to_gwp).collect::<Option<_>>()?),
                },
            ];
            GwpValue::Record(gwp::types::Record { fields })
        }
        Value::GCounter(counts) => {
            let total: u64 = counts.values().sum();
            let mut fields: Vec<gwp::types::Field> = counts
                .iter()
                .map(|(k, v)| gwp::types::Field {
                    name: k.clone(),
                    value: GwpValue::Integer(*v as i64),
                })
                .collect();
            fields.sort_by(|a, b| a.name.cmp(&b.name));
            let replicas = GwpValue::Record(gwp::types::Record { fields });
            GwpValue::Record(gwp::types::Record {
                fields: vec![
                    gwp::types::Field {
                        name: "$gcounter".to_string(),
                        value: replicas,
                    },
                    gwp::types::Field {
                        name: "$value".to_string(),
                        value: GwpValue::Integer(total as i64),
                    },
                ],
            })
        }
        Value::OnCounter { pos, neg } => {
            let pos_sum: i64 = pos.values().copied().map(|v| v as i64).sum();
            let neg_sum: i64 = neg.values().copied().map(|v| v as i64).sum();
            GwpValue::Record(gwp::types::Record {
                fields: vec![
                    gwp::types::Field {
                        name: "$pncounter".to_string(),
                        value: GwpValue::Boolean(true),
                    },
                    gwp::types::Field {
                        name: "$value".to_string(),
                        value: GwpValue::Integer(pos_sum - neg_sum),
                    },
                ],
            })
        }
        Value::Decimal(d) => GwpValue::Decimal {
            unscaled: unscaled_bytes(d.mantissa()),
            scale: i32::from(d.scale()),
        },
        // GWP has no RDF term: a literal of a known XSD type as that value,
        // any other term as its text.
        Value::RdfTerm(term) => grafeo_to_gwp(&term.export_value())?,
        // GWP has no point type: the tagged record grafeo's bindings use in
        // JSON, `{"$point": {"crs": ..., "longitude": ..., "latitude": ...}}`.
        Value::Point(point) => grafeo_to_gwp(&point_tag(point))?,
        _ => GwpValue::Null,
    })
}

/// The time at the same instant with the seconds of `offset` taken off: GWP has whole minutes in
/// an offset.
fn with_whole_minutes(time: Time, offset: i32) -> Time {
    const DAY_SECONDS: i32 = 86_400;
    const SECOND_NANOS: u64 = 1_000_000_000;
    let shift = (-(offset % 60)).rem_euclid(DAY_SECONDS).unsigned_abs();
    let nanos = time.as_nanos() + u64::from(shift) * SECOND_NANOS;
    Time::from_nanos(nanos % (u64::from(DAY_SECONDS.unsigned_abs()) * SECOND_NANOS)).unwrap_or(time)
}

/// The clock of a time, without its offset.
fn local_time(time: Time) -> gwp::types::LocalTime {
    gwp::types::LocalTime {
        hour: time.hour(),
        minute: time.minute(),
        second: time.second(),
        nanosecond: time.nanosecond(),
    }
}

/// The shortest big-endian two's complement bytes of `value` (GWP's decimal
/// encoding).
fn unscaled_bytes(value: i128) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let mut start = 0;
    // Drop leading bytes that only repeat the sign of the next one.
    while start < bytes.len() - 1 {
        let (byte, next) = (bytes[start], bytes[start + 1]);
        if (byte == 0x00 && next & 0x80 == 0) || (byte == 0xFF && next & 0x80 != 0) {
            start += 1;
        } else {
            break;
        }
    }
    bytes[start..].to_vec()
}

/// The value of big-endian two's complement bytes, when it fits an `i128`.
fn unscaled_value(bytes: &[u8]) -> Option<i128> {
    if bytes.is_empty() || bytes.len() > 16 {
        return None;
    }
    let fill = if bytes[0] & 0x80 == 0 { 0x00 } else { 0xFF };
    let mut full = [fill; 16];
    full[16 - bytes.len()..].copy_from_slice(bytes);
    Some(i128::from_be_bytes(full))
}

/// Converts GWP parameters to grafeo-engine parameters. A value grafeo cannot
/// represent is an error naming the parameter, as over Bolt.
pub fn convert_params(
    params: &HashMap<String, GwpValue>,
) -> Result<HashMap<String, grafeo_common::Value>, GqlError> {
    params
        .iter()
        .map(|(name, value)| {
            let converted = gwp_to_grafeo(value).ok_or_else(|| {
                GqlError::status(
                    gwp::status::DATA_EXCEPTION,
                    format!("parameter ${name} holds a value that grafeo cannot represent"),
                )
            })?;
            Ok((name.clone(), converted))
        })
        .collect()
}

/// Converts a GWP `Value` to a `grafeo_common::Value`, using `Null` for
/// unsupported types. Used by the search filter conversion path.
pub fn gwp_to_grafeo_common(value: &GwpValue) -> grafeo_common::Value {
    gwp_to_grafeo(value).unwrap_or(grafeo_common::Value::Null)
}

/// Converts a GWP `Value` to a grafeo-engine `Value`.
/// Returns None for types that grafeo-engine doesn't support as parameters,
/// and for a list or record that holds one.
fn gwp_to_grafeo(value: &GwpValue) -> Option<grafeo_common::Value> {
    use grafeo_common::Value;
    match value {
        GwpValue::Null => Some(Value::Null),
        GwpValue::Boolean(b) => Some(Value::Bool(*b)),
        GwpValue::Integer(i) => Some(Value::Int64(*i)),
        GwpValue::UnsignedInteger(u) => i64::try_from(*u).ok().map(Value::Int64),
        GwpValue::Float(f) => Some(Value::Float64(*f)),
        GwpValue::String(s) => Some(Value::String(s.as_str().into())),
        GwpValue::Bytes(b) => Some(Value::Bytes(b.clone().into())),
        GwpValue::List(items) => {
            let converted = items
                .iter()
                .map(gwp_to_grafeo)
                .collect::<Option<Vec<_>>>()?;
            Some(Value::List(converted.into()))
        }
        GwpValue::Record(rec) => {
            let map = rec
                .fields
                .iter()
                .map(|f| {
                    gwp_to_grafeo(&f.value).map(|gv| (grafeo_common::PropertyKey::new(&f.name), gv))
                })
                .collect::<Option<std::collections::BTreeMap<_, _>>>()?;
            // A tagged record (`$point`, see `tagged_value`) is the value it stands for.
            Some(tagged_value(&map).unwrap_or_else(|| Value::Map(std::sync::Arc::new(map))))
        }
        GwpValue::Date(d) => {
            grafeo_common::types::Date::from_ymd(d.year, d.month, d.day).map(Value::Date)
        }
        GwpValue::LocalTime(t) => {
            grafeo_common::types::Time::from_hms_nano(t.hour, t.minute, t.second, t.nanosecond)
                .map(Value::Time)
        }
        GwpValue::ZonedTime(zt) => grafeo_common::types::Time::from_hms_nano(
            zt.time.hour,
            zt.time.minute,
            zt.time.second,
            zt.time.nanosecond,
        )
        .map(|t| Value::Time(t.with_offset(zt.offset_minutes * 60))),
        GwpValue::Duration(d) => {
            let day_nanos = 86_400_000_000_000i64;
            let days = d.nanoseconds / day_nanos;
            let nanos = d.nanoseconds % day_nanos;
            Some(Value::Duration(grafeo_common::types::Duration::new(
                d.months, days, nanos,
            )))
        }
        GwpValue::Decimal { unscaled, scale } => {
            let scale = u8::try_from(*scale).ok()?;
            grafeo_common::types::Decimal::new(unscaled_value(unscaled)?, scale)
                .ok()
                .map(Value::Decimal)
        }
        GwpValue::LocalDateTime(dt) => grafeo_common::types::Timestamp::checked_from_date_time(
            grafeo_common::types::Date::from_ymd(dt.date.year, dt.date.month, dt.date.day)?,
            grafeo_common::types::Time::from_hms_nano(
                dt.time.hour,
                dt.time.minute,
                dt.time.second,
                dt.time.nanosecond,
            )?,
        )
        .map(Value::Timestamp),
        // Graph types and zoned datetimes not yet supported as engine parameters
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grafeo_common::Value;

    /// The GWP value of `value`, which has one.
    fn grafeo_to_gwp(value: &Value) -> GwpValue {
        super::grafeo_to_gwp(value).unwrap()
    }

    #[test]
    fn rdf_terms_become_plain_values() {
        use grafeo_common::types::rdf::Term;
        let term = |t: Term| Value::RdfTerm(std::sync::Arc::new(t));
        assert!(matches!(
            grafeo_to_gwp(&term(Term::iri("http://example.org/a"))),
            GwpValue::String(ref s) if s == "http://example.org/a"
        ));
        assert!(matches!(
            grafeo_to_gwp(&term(Term::literal("Alix"))),
            GwpValue::String(ref s) if s == "Alix"
        ));
        assert!(matches!(
            grafeo_to_gwp(&term(Term::typed_literal(
                "30",
                grafeo_common::types::rdf::Literal::XSD_INTEGER
            ))),
            GwpValue::Integer(30)
        ));
    }

    #[test]
    fn grafeo_to_gwp_primitives() {
        assert!(matches!(grafeo_to_gwp(&Value::Null), GwpValue::Null));
        assert!(matches!(
            grafeo_to_gwp(&Value::Bool(true)),
            GwpValue::Boolean(true)
        ));
        assert!(matches!(
            grafeo_to_gwp(&Value::Int64(42)),
            GwpValue::Integer(42)
        ));
        assert!(matches!(
            grafeo_to_gwp(&Value::Float64(1.23)),
            GwpValue::Float(f) if (f - 1.23).abs() < f64::EPSILON
        ));
    }

    #[test]
    fn decimals_keep_their_digits_and_scale() {
        for text in [
            "1.50",
            "-1.50",
            "0.01",
            "-128",
            "127",
            "12345678901234567890.123",
        ] {
            let dec = grafeo_common::types::Decimal::parse(text).unwrap();
            let gwp = grafeo_to_gwp(&grafeo_common::Value::Decimal(dec));
            let GwpValue::Decimal {
                ref unscaled,
                scale,
            } = gwp
            else {
                panic!("{text} encodes as {gwp:?}");
            };
            assert_eq!(scale, i32::from(dec.scale()), "{text}");
            assert_eq!(unscaled_value(unscaled), Some(dec.mantissa()), "{text}");
            assert_eq!(
                gwp_to_grafeo(&gwp),
                Some(grafeo_common::Value::Decimal(dec)),
                "{text}"
            );
        }
        assert_eq!(unscaled_bytes(150), vec![0x00, 0x96]);
        assert_eq!(unscaled_bytes(-150), vec![0xFF, 0x6A]);
        assert_eq!(unscaled_bytes(0), vec![0x00]);
    }

    #[test]
    fn grafeo_to_gwp_string() {
        let val = grafeo_to_gwp(&Value::String("hello".into()));
        assert!(matches!(val, GwpValue::String(s) if s == "hello"));
    }

    #[test]
    fn grafeo_to_gwp_list() {
        let list = Value::List(vec![Value::Int64(1), Value::Int64(2)].into());
        let gwp = grafeo_to_gwp(&list);
        if let GwpValue::List(items) = gwp {
            assert_eq!(items.len(), 2);
        } else {
            panic!("expected GwpValue::List");
        }
    }

    #[test]
    fn grafeo_to_gwp_vector() {
        let vec = Value::Vector(vec![1.0f32, 2.0].into());
        let gwp = grafeo_to_gwp(&vec);
        if let GwpValue::List(items) = gwp {
            assert_eq!(items.len(), 2);
            assert!(matches!(items[0], GwpValue::Float(f) if (f - 1.0).abs() < f64::EPSILON));
        } else {
            panic!("expected GwpValue::List for vector");
        }
    }

    #[test]
    fn gwp_to_grafeo_roundtrip() {
        let params = HashMap::from([
            ("str".to_string(), GwpValue::String("hello".to_string())),
            ("num".to_string(), GwpValue::Integer(42)),
            ("flag".to_string(), GwpValue::Boolean(true)),
        ]);
        let converted = convert_params(&params).unwrap();
        assert_eq!(converted.len(), 3);
        assert!(matches!(
            converted.get("str"),
            Some(Value::String(s)) if s.as_str() == "hello"
        ));
        assert!(matches!(converted.get("num"), Some(Value::Int64(42))));
        assert!(matches!(converted.get("flag"), Some(Value::Bool(true))));
    }

    #[test]
    fn gwp_to_grafeo_duration_supported() {
        let params = HashMap::from([(
            "dur".to_string(),
            GwpValue::Duration(gwp::types::Duration {
                months: 0,
                nanoseconds: 86_400_000_000_000,
            }),
        )]);
        let converted = convert_params(&params).unwrap();
        assert_eq!(converted.len(), 1);
        assert!(matches!(converted.get("dur"), Some(Value::Duration(_))));
    }

    #[test]
    fn gwp_to_grafeo_record_to_map() {
        let rec = GwpValue::Record(gwp::types::Record {
            fields: vec![
                gwp::types::Field {
                    name: "src".to_string(),
                    value: GwpValue::String("person_0".to_string()),
                },
                gwp::types::Field {
                    name: "tgt".to_string(),
                    value: GwpValue::String("person_1".to_string()),
                },
                gwp::types::Field {
                    name: "weight".to_string(),
                    value: GwpValue::Float(1.5),
                },
            ],
        });
        let grafeo = gwp_to_grafeo(&rec).expect("Record should convert to Map");
        if let Value::Map(map) = grafeo {
            assert_eq!(map.len(), 3);
            assert!(matches!(
                map.get(&grafeo_common::PropertyKey::new("src")),
                Some(Value::String(s)) if s.as_str() == "person_0"
            ));
            assert!(matches!(
                map.get(&grafeo_common::PropertyKey::new("weight")),
                Some(Value::Float64(f)) if (*f - 1.5).abs() < f64::EPSILON
            ));
        } else {
            panic!("expected Value::Map");
        }
    }

    #[test]
    fn temporal_round_trip_date() {
        let date = grafeo_common::types::Date::from_ymd(2024, 6, 15).unwrap();
        let gwp = grafeo_to_gwp(&Value::Date(date));
        let GwpValue::Date(d) = &gwp else {
            panic!("expected GwpValue::Date");
        };
        assert_eq!((d.year, d.month, d.day), (2024, 6, 15));

        // Round-trip back to grafeo
        let grafeo = gwp_to_grafeo(&gwp).unwrap();
        assert_eq!(grafeo, Value::Date(date));
    }

    #[test]
    fn temporal_round_trip_local_time() {
        let time = grafeo_common::types::Time::from_hms_nano(14, 30, 45, 123_000_000).unwrap();
        let gwp = grafeo_to_gwp(&Value::Time(time));
        let GwpValue::LocalTime(t) = &gwp else {
            panic!("expected GwpValue::LocalTime, got {gwp:?}");
        };
        assert_eq!(
            (t.hour, t.minute, t.second, t.nanosecond),
            (14, 30, 45, 123_000_000)
        );

        let grafeo = gwp_to_grafeo(&gwp).unwrap();
        if let Value::Time(t) = grafeo {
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
        let gwp = grafeo_to_gwp(&Value::Time(time));
        let GwpValue::ZonedTime(zt) = &gwp else {
            panic!("expected GwpValue::ZonedTime, got {gwp:?}");
        };
        assert_eq!(zt.offset_minutes, 60);

        let grafeo = gwp_to_grafeo(&gwp).unwrap();
        if let Value::Time(t) = grafeo {
            assert_eq!(t.offset_seconds(), Some(3600));
        } else {
            panic!("expected Value::Time");
        }
    }

    #[test]
    fn temporal_duration_preserves_components() {
        let dur = grafeo_common::types::Duration::new(2, 10, 500_000_000);
        let gwp = grafeo_to_gwp(&Value::Duration(dur));
        let GwpValue::Duration(d) = &gwp else {
            panic!("expected GwpValue::Duration");
        };
        assert_eq!(d.months, 2);
        // GWP packs days into nanoseconds: 10 * 86_400_000_000_000 + 500_000_000
        let expected_nanos = 10 * 86_400_000_000_000i64 + 500_000_000;
        assert_eq!(d.nanoseconds, expected_nanos);

        // Round-trip: should reconstruct the same days and sub-day nanos
        let grafeo = gwp_to_grafeo(&gwp).unwrap();
        if let Value::Duration(rt) = grafeo {
            assert_eq!(rt.months(), 2);
            assert_eq!(rt.days(), 10);
            assert_eq!(rt.nanos(), 500_000_000);
        } else {
            panic!("expected Value::Duration");
        }
    }

    #[test]
    fn zoned_datetime_encodes_correctly() {
        let zdt = grafeo_common::types::ZonedDatetime::parse("2024-06-15T10:30:00+05:30").unwrap();
        let gwp = grafeo_to_gwp(&Value::ZonedDatetime(zdt));
        let GwpValue::ZonedDateTime(dt) = &gwp else {
            panic!("expected GwpValue::ZonedDateTime");
        };
        assert_eq!((dt.date.year, dt.date.month, dt.date.day), (2024, 6, 15));
        assert_eq!((dt.time.hour, dt.time.minute), (10, 30));
        assert_eq!(dt.offset_minutes, 330); // 5h30m = 330 minutes
    }

    /// GWP has whole minutes in an offset: the seconds go into the local time, so the instant
    /// stays the same.
    #[test]
    fn an_offset_with_seconds_keeps_its_instant() {
        let time = grafeo_common::types::Time::parse_display("12:34:56+02:05:59").unwrap();
        let datetime =
            grafeo_common::types::ZonedDatetime::parse_display("2024-06-15T00:00:30-02:05:59")
                .unwrap();

        let GwpValue::ZonedTime(time) = grafeo_to_gwp(&Value::Time(time)) else {
            panic!("expected GwpValue::ZonedTime");
        };
        let GwpValue::ZonedDateTime(datetime) = grafeo_to_gwp(&Value::ZonedDatetime(datetime))
        else {
            panic!("expected GwpValue::ZonedDateTime");
        };

        let clock = |time: &gwp::types::LocalTime| (time.hour, time.minute, time.second);
        assert_eq!(
            (clock(&time.time), time.offset_minutes),
            ((12, 33, 57), 125)
        );
        assert_eq!(datetime.date.day, 15);
        assert_eq!(
            (clock(&datetime.time), datetime.offset_minutes),
            ((0, 1, 29), -125)
        );
    }

    /// A datetime past the last timestamp has no value in grafeo, and is not read as another instant.
    #[test]
    fn a_datetime_past_the_last_timestamp_is_no_parameter() {
        let parameter = GwpValue::LocalDateTime(gwp::types::LocalDateTime {
            date: gwp::types::Date {
                year: 300_000,
                month: 1,
                day: 1,
            },
            time: gwp::types::LocalTime {
                hour: 0,
                minute: 0,
                second: 0,
                nanosecond: 0,
            },
        });

        assert_eq!(gwp_to_grafeo(&parameter), None);
    }

    /// An unsigned integer past the last INT64 has no value in grafeo, and is not read as a
    /// negative one.
    #[test]
    fn an_unsigned_integer_past_the_last_int64_is_no_parameter() {
        let last = u64::try_from(i64::MAX).unwrap();
        for (unsigned, expected) in [
            (0, Some(Value::Int64(0))),
            (last, Some(Value::Int64(i64::MAX))),
            (last + 1, None),
            (u64::MAX, None),
        ] {
            let parameter = GwpValue::UnsignedInteger(unsigned);
            assert_eq!(gwp_to_grafeo(&parameter), expected, "{unsigned}");
        }
    }

    /// Every duration of GWP has a value in grafeo that reads back as the same one.
    #[test]
    fn the_longest_durations_of_gwp_are_parameters() {
        for nanoseconds in [i64::MIN, -1, 0, i64::MAX] {
            let parameter = GwpValue::Duration(gwp::types::Duration {
                months: -7,
                nanoseconds,
            });
            let value = gwp_to_grafeo(&parameter).unwrap();
            assert_eq!(grafeo_to_gwp(&value), parameter);
        }
    }

    #[test]
    fn path_encodes_as_record_with_nodes_and_edges() {
        let path = Value::Path {
            nodes: vec![Value::String("a".into()), Value::String("b".into())].into(),
            edges: vec![Value::String("e1".into())].into(),
        };
        let gwp = grafeo_to_gwp(&path);
        let GwpValue::Record(rec) = &gwp else {
            panic!("expected GwpValue::Record for path");
        };
        assert_eq!(rec.fields.len(), 2);
        assert_eq!(rec.fields[0].name, "nodes");
        assert_eq!(rec.fields[1].name, "edges");
        if let GwpValue::List(nodes) = &rec.fields[0].value {
            assert_eq!(nodes.len(), 2);
        } else {
            panic!("expected List for nodes");
        }
    }

    #[test]
    fn timestamps_round_trip_as_local_datetimes() {
        let micros = 1_705_314_600_123_456;
        let ts = Value::Timestamp(grafeo_common::types::Timestamp::from_micros(micros));
        let gwp = grafeo_to_gwp(&ts);
        let GwpValue::LocalDateTime(dt) = &gwp else {
            panic!("expected GwpValue::LocalDateTime, got {gwp:?}");
        };
        assert_eq!((dt.date.year, dt.date.month, dt.date.day), (2024, 1, 15));
        assert_eq!(
            (
                dt.time.hour,
                dt.time.minute,
                dt.time.second,
                dt.time.nanosecond
            ),
            (10, 30, 0, 123_456_000)
        );
        assert_eq!(gwp_to_grafeo(&gwp), Some(ts));
        let before_epoch = Value::Timestamp(grafeo_common::types::Timestamp::from_micros(-1));
        assert_eq!(
            gwp_to_grafeo(&grafeo_to_gwp(&before_epoch)),
            Some(before_epoch)
        );
    }

    #[test]
    fn points_round_trip_as_tagged_records() {
        use grafeo_common::types::{Crs, Point};
        let field = |name: &str, value: GwpValue| gwp::types::Field {
            name: name.to_string(),
            value,
        };
        let wgs84 = Value::Point(Point::new(Crs::Wgs84, 4.9041, 52.3676, None).unwrap());
        let gwp = grafeo_to_gwp(&wgs84);
        let expected = GwpValue::Record(gwp::types::Record {
            fields: vec![field(
                "$point",
                GwpValue::Record(gwp::types::Record {
                    fields: vec![
                        field("crs", GwpValue::String("wgs-84".to_string())),
                        field("latitude", GwpValue::Float(52.3676)),
                        field("longitude", GwpValue::Float(4.9041)),
                    ],
                }),
            )],
        });
        assert_eq!(gwp, expected);
        assert_eq!(gwp_to_grafeo(&gwp), Some(wgs84));
        for point in [
            Point::new(Crs::Wgs84_3d, 6.8652, 45.8326, Some(4805.59)).unwrap(),
            Point::new(Crs::Cartesian, 3.0, -0.5, None).unwrap(),
            Point::new(Crs::Cartesian3d, 0.1, 0.2, Some(0.3)).unwrap(),
        ] {
            let value = Value::Point(point);
            assert_eq!(gwp_to_grafeo(&grafeo_to_gwp(&value)), Some(value));
        }
        // A record of coordinates without the tag stays a map.
        let plain = GwpValue::Record(gwp::types::Record {
            fields: vec![
                field("x", GwpValue::Float(1.0)),
                field("y", GwpValue::Float(2.0)),
            ],
        });
        assert!(matches!(gwp_to_grafeo(&plain), Some(Value::Map(_))));
    }

    #[test]
    fn gwp_to_grafeo_list_of_records() {
        // This is the UNWIND $edges pattern: list of dicts
        let edges = GwpValue::List(vec![
            GwpValue::Record(gwp::types::Record {
                fields: vec![gwp::types::Field {
                    name: "id".to_string(),
                    value: GwpValue::String("a".to_string()),
                }],
            }),
            GwpValue::Record(gwp::types::Record {
                fields: vec![gwp::types::Field {
                    name: "id".to_string(),
                    value: GwpValue::String("b".to_string()),
                }],
            }),
        ]);
        let grafeo = gwp_to_grafeo(&edges).expect("List of records should convert");
        if let Value::List(items) = grafeo {
            assert_eq!(items.len(), 2);
            // Each item should be a Map
            assert!(matches!(&items[0], Value::Map(_)));
            assert!(matches!(&items[1], Value::Map(_)));
        } else {
            panic!("expected Value::List");
        }
    }
}
