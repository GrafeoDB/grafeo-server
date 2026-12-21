//! Value encoding: bridges grafeo-service types to HTTP JSON types.
//!
//! Includes [`StreamingQueryBody`] for incremental JSON encoding of
//! large query results, producing output byte-identical to the
//! materialized `QueryResponse` serialization.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::response::Response;
use futures_util::Stream;
use grafeo_engine::database::QueryResult;
use grafeo_service::stream::DEFAULT_BATCH_SIZE;
use grafeo_service::tagged::{point_tag, tagged_value};
use grafeo_service::types::WriteCountersInfo;

use crate::error::ApiError;
use crate::types::{QueryResponse, QueryWarning};

/// Converts a Grafeo `Value` to a JSON value, as grafeo's bindings encode
/// it: a type JSON has no literal for is a tagged object (`$decimal`,
/// `$timestamp_us`, `$date`, `$time`, `$duration`, `$zoned_datetime`,
/// `$bytes`, `$float`, `$point`, `$term`, `$path`, `$gcounter`,
/// `$pncounter`), which [`json_to_value`] reads back where grafeo does.
pub fn value_to_json(value: &grafeo_common::Value) -> serde_json::Value {
    use base64::Engine as _;
    use grafeo_common::Value;
    match value {
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Int64(i) => serde_json::json!(i),
        // JSON has no NaN or infinities.
        Value::Float64(f) if f.is_nan() => serde_json::json!({ "$float": "NaN" }),
        Value::Float64(f) if f.is_infinite() => serde_json::json!({
            "$float": if f.is_sign_positive() { "Infinity" } else { "-Infinity" }
        }),
        Value::Float64(f) => serde_json::json!(f),
        // Exact, with its scale: `{"$decimal": "1.50"}`.
        Value::Decimal(d) => serde_json::json!({ "$decimal": d.to_string() }),
        Value::String(s) => serde_json::Value::String(s.to_string()),
        Value::Bytes(b) => {
            serde_json::json!({ "$bytes": base64::engine::general_purpose::STANDARD.encode(b) })
        }
        // Microseconds since the epoch.
        Value::Timestamp(t) => serde_json::json!({ "$timestamp_us": t.as_micros() }),
        Value::Date(d) => serde_json::json!({ "$date": d.to_string() }),
        Value::Time(t) => serde_json::json!({ "$time": t.to_string() }),
        Value::Duration(d) => serde_json::json!({ "$duration": d.to_string() }),
        Value::ZonedDatetime(zdt) => serde_json::json!({ "$zoned_datetime": zdt.to_string() }),
        Value::List(items) => serde_json::Value::Array(items.iter().map(value_to_json).collect()),
        Value::Map(map) => {
            let obj: serde_json::Map<String, serde_json::Value> = map
                .iter()
                .map(|(k, v)| (k.to_string(), value_to_json(v)))
                .collect();
            serde_json::Value::Object(obj)
        }
        Value::Vector(v) => serde_json::json!(v.as_ref()),
        Value::Path { nodes, edges } => serde_json::json!({ "$path": {
            "nodes": nodes.iter().map(value_to_json).collect::<Vec<_>>(),
            "edges": edges.iter().map(value_to_json).collect::<Vec<_>>(),
        }}),
        Value::GCounter(counts) => serde_json::json!({ "$gcounter": counts.as_ref() }),
        Value::OnCounter { pos, neg } => serde_json::json!({ "$pncounter": {
            "pos": pos.as_ref(),
            "neg": neg.as_ref(),
        }}),
        // The term form of SPARQL 1.1 Query Results JSON, in the `$term` tag.
        Value::RdfTerm(term) => {
            serde_json::json!({ "$term": crate::encode_sparql::rdf_term_json(term) })
        }
        Value::Point(point) => value_to_json(&point_tag(point)),
        _ => serde_json::Value::Null,
    }
}

/// Converts an engine `QueryResult` to an HTTP `QueryResponse` with JSON values.
pub fn query_result_to_response(result: &QueryResult) -> QueryResponse {
    let gql_status = {
        let code = result.gql_status.as_str();
        if code == "00000" {
            None
        } else {
            Some(code.to_owned())
        }
    };
    QueryResponse {
        columns: result.columns.clone(),
        rows: result
            .rows()
            .iter()
            .map(|row| row.iter().map(value_to_json).collect())
            .collect(),
        execution_time_ms: result.execution_time_ms,
        rows_scanned: result.rows_scanned,
        gql_status,
        counters: WriteCountersInfo::from_result(result),
        warnings: query_warnings(result),
    }
}

/// The statement's warnings as grafeo gives them: each once, ordered by code.
fn query_warnings(result: &QueryResult) -> Vec<QueryWarning> {
    result
        .warnings()
        .iter()
        .map(|warning| QueryWarning {
            code: warning.code.as_str().to_owned(),
            kind: warning.kind.as_str().to_owned(),
            message: warning.message.clone(),
        })
        .collect()
}

/// Reads a JSON value as grafeo's bindings read a parameter: plain JSON as
/// its value, and a tagged object (`{"$point": {...}}`,
/// `{"$timestamp_us": 1705314600000000}`, see [`tagged_value`]) as the value
/// it stands for. A tagged object whose content does not read stays a map.
pub fn json_to_value(json: &serde_json::Value) -> Result<grafeo_common::Value, String> {
    use grafeo_common::Value;
    Ok(match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        // shortcut: without serde_json's `arbitrary_precision` an integer past u64 arrives as a
        // float, so it is a FLOAT64 where grafeo reads an exact DECIMAL; upgrade with that feature.
        serde_json::Value::Number(n) => {
            Value::from_number_text(&n.to_string()).map_err(|e| e.to_string())?
        }
        serde_json::Value::String(s) => Value::String(s.as_str().into()),
        serde_json::Value::Array(items) => Value::List(
            items
                .iter()
                .map(json_to_value)
                .collect::<Result<Vec<_>, _>>()?
                .into(),
        ),
        serde_json::Value::Object(fields) => {
            let map = fields
                .iter()
                .map(|(key, value)| {
                    Ok((
                        grafeo_common::PropertyKey::new(key.as_str()),
                        json_to_value(value)?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, String>>()?;
            tagged_value(&map).unwrap_or_else(|| Value::Map(Arc::new(map)))
        }
    })
}

/// Converts optional JSON params to engine param format (see [`json_to_value`]).
pub fn convert_json_params(
    params: Option<&serde_json::Value>,
) -> Result<Option<HashMap<String, grafeo_common::Value>>, ApiError> {
    let Some(params) = params else {
        return Ok(None);
    };
    let fields = params
        .as_object()
        .ok_or_else(|| ApiError::bad_request("invalid params: params must be an object"))?;
    fields
        .iter()
        .map(|(key, value)| {
            json_to_value(value)
                .map(|value| (key.clone(), value))
                .map_err(|e| {
                    ApiError::bad_request(format!("invalid params: parameter '{key}': {e}"))
                })
        })
        .collect::<Result<HashMap<_, _>, _>>()
        .map(Some)
}

// ---------------------------------------------------------------------------
// Streaming JSON body
// ---------------------------------------------------------------------------

/// Phase of the JSON streaming state machine.
enum JsonStreamPhase {
    /// Next poll yields the JSON prefix: `{"columns":[...],"rows":[`
    Prefix,
    /// Next poll encodes rows starting at `offset` into a JSON array chunk.
    Rows { offset: usize, needs_comma: bool },
    /// Next poll yields the closing fields and brace.
    Suffix,
    /// Stream exhausted.
    Done,
}

/// Streaming HTTP body that produces a `QueryResponse`-compatible JSON
/// document incrementally.
///
/// Each `poll_next` encodes at most `batch_size` rows, keeping peak
/// memory for the encoded output proportional to the batch size rather
/// than the total row count.  The concatenated output is byte-identical
/// to `serde_json::to_string(&QueryResponse { ... })`.
pub struct StreamingQueryBody {
    result: QueryResult,
    batch_size: usize,
    phase: JsonStreamPhase,
}

impl StreamingQueryBody {
    /// Creates a new streaming body from a `QueryResult`.
    pub fn new(result: QueryResult) -> Self {
        Self {
            result,
            batch_size: DEFAULT_BATCH_SIZE,
            phase: JsonStreamPhase::Prefix,
        }
    }
}

impl Stream for StreamingQueryBody {
    type Item = Result<String, Infallible>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        match this.phase {
            JsonStreamPhase::Prefix => {
                let columns_json = serde_json::to_string(&this.result.columns)
                    .expect("column names are always serializable");
                let prefix = format!(r#"{{"columns":{columns_json},"rows":["#);

                this.phase = if this.result.rows().is_empty() {
                    JsonStreamPhase::Suffix
                } else {
                    JsonStreamPhase::Rows {
                        offset: 0,
                        needs_comma: false,
                    }
                };

                Poll::Ready(Some(Ok(prefix)))
            }

            JsonStreamPhase::Rows {
                offset,
                needs_comma,
            } => {
                let end = (offset + this.batch_size).min(this.result.rows().len());
                let mut buf = String::new();

                for (i, row) in this.result.rows()[offset..end].iter().enumerate() {
                    if needs_comma || i > 0 {
                        buf.push(',');
                    }
                    let json_row: Vec<serde_json::Value> = row.iter().map(value_to_json).collect();
                    buf.push_str(
                        &serde_json::to_string(&json_row)
                            .expect("serde_json::Value is always serializable"),
                    );
                }

                this.phase = if end >= this.result.rows().len() {
                    JsonStreamPhase::Suffix
                } else {
                    JsonStreamPhase::Rows {
                        offset: end,
                        needs_comma: true,
                    }
                };

                Poll::Ready(Some(Ok(buf)))
            }

            JsonStreamPhase::Suffix => {
                let mut suffix = String::from("]");

                if let Some(ms) = this.result.execution_time_ms {
                    suffix.push_str(r#","execution_time_ms":"#);
                    // Use serde_json to match QueryResponse serialization format
                    let v = serde_json::json!(ms);
                    suffix.push_str(&v.to_string());
                }
                if let Some(scanned) = this.result.rows_scanned {
                    suffix.push_str(r#","rows_scanned":"#);
                    let v = serde_json::json!(scanned);
                    suffix.push_str(&v.to_string());
                }
                {
                    let code = this.result.gql_status.as_str();
                    if code != "00000" {
                        suffix.push_str(r#","gql_status":""#);
                        suffix.push_str(code);
                        suffix.push('"');
                    }
                }
                if let Some(counters) = WriteCountersInfo::from_result(&this.result) {
                    suffix.push_str(r#","counters":"#);
                    suffix.push_str(
                        &serde_json::to_string(&counters)
                            .expect("WriteCountersInfo is always serializable"),
                    );
                }
                suffix.push_str(r#","warnings":"#);
                suffix.push_str(
                    &serde_json::to_string(&query_warnings(&this.result))
                        .expect("QueryWarning is always serializable"),
                );
                suffix.push('}');

                this.phase = JsonStreamPhase::Done;
                Poll::Ready(Some(Ok(suffix)))
            }

            JsonStreamPhase::Done => Poll::Ready(None),
        }
    }
}

/// Creates a streaming HTTP `Response<Body>` from a `QueryResult`.
///
/// The response produces JSON identical to `Json<QueryResponse>`, but
/// encoded incrementally in batches to reduce peak memory.
pub fn streaming_json_response(result: QueryResult) -> Response<Body> {
    let stream = StreamingQueryBody::new(result);
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from_stream(stream))
        .expect("response builder with valid header is infallible")
}

#[cfg(test)]
mod tests {
    use super::*;
    use grafeo_common::Value;

    #[test]
    fn value_to_json_primitives() {
        assert_eq!(value_to_json(&Value::Null), serde_json::Value::Null);
        assert_eq!(value_to_json(&Value::Bool(true)), serde_json::json!(true));
        assert_eq!(value_to_json(&Value::Int64(42)), serde_json::json!(42));
        assert_eq!(
            value_to_json(&Value::Float64(1.23)),
            serde_json::json!(1.23)
        );
        assert_eq!(
            value_to_json(&Value::String("hello".into())),
            serde_json::json!("hello")
        );
    }

    #[test]
    fn value_to_json_list() {
        let list = Value::List(vec![Value::Int64(1), Value::Int64(2)].into());
        assert_eq!(value_to_json(&list), serde_json::json!([1, 2]));
    }

    #[test]
    fn value_to_json_map() {
        use std::collections::BTreeMap;
        use std::sync::Arc;
        let mut m = BTreeMap::new();
        m.insert("key".into(), Value::String("val".into()));
        let map = Value::Map(Arc::new(m));
        let json = value_to_json(&map);
        assert_eq!(json["key"], "val");
    }

    #[test]
    fn value_to_json_temporal_types() {
        // Decimal wraps in {"$decimal": "..."}, keeping its scale
        let dec = grafeo_common::types::Decimal::parse("1.50").unwrap();
        let json = value_to_json(&Value::Decimal(dec));
        assert_eq!(json, serde_json::json!({ "$decimal": "1.50" }));

        // Date wraps in {"$date": "..."}
        let date = grafeo_common::types::Date::from_ymd(2024, 6, 15).unwrap();
        let json = value_to_json(&Value::Date(date));
        assert_eq!(json["$date"].as_str().unwrap(), "2024-06-15");

        // Time wraps in {"$time": "..."}
        let time = grafeo_common::types::Time::from_hms(14, 30, 0).unwrap();
        let json = value_to_json(&Value::Time(time));
        assert!(json["$time"].is_string());

        // Duration wraps in {"$duration": "..."}
        let dur = grafeo_common::types::Duration::new(1, 2, 0);
        let json = value_to_json(&Value::Duration(dur));
        assert!(json["$duration"].is_string());

        // ZonedDatetime wraps in {"$zoned_datetime": "..."}, and reads back
        let zdt = grafeo_common::types::ZonedDatetime::parse("2024-06-15T10:30:00+05:30").unwrap();
        let json = value_to_json(&Value::ZonedDatetime(zdt));
        assert_eq!(
            json,
            serde_json::json!({ "$zoned_datetime": "2024-06-15T10:30:00+05:30" })
        );
        assert_eq!(json_to_value(&json).unwrap(), Value::ZonedDatetime(zdt));
    }

    /// A path goes out in the `$path` tag, which nothing reads back.
    #[test]
    fn value_to_json_path() {
        let path = Value::Path {
            nodes: vec![Value::Int64(1), Value::Int64(2)].into(),
            edges: vec![Value::String("e".into())].into(),
        };
        let json = value_to_json(&path);
        assert_eq!(
            json,
            serde_json::json!({ "$path": { "nodes": [1, 2], "edges": ["e"] } })
        );
        assert!(matches!(json_to_value(&json).unwrap(), Value::Map(_)));
    }

    /// Counters go out as grafeo's bindings give them: the count per replica.
    #[test]
    fn counters_go_out_per_replica() {
        let counts = HashMap::from([("node-a".to_string(), 10_u64), ("node-b".to_string(), 5)]);
        assert_eq!(
            value_to_json(&Value::GCounter(Arc::new(counts))),
            serde_json::json!({ "$gcounter": { "node-a": 10, "node-b": 5 } })
        );
        let on = Value::OnCounter {
            pos: Arc::new(HashMap::from([("r1".to_string(), 8_u64)])),
            neg: Arc::new(HashMap::from([("r1".to_string(), 3_u64)])),
        };
        assert_eq!(
            value_to_json(&on),
            serde_json::json!({ "$pncounter": { "pos": { "r1": 8 }, "neg": { "r1": 3 } } })
        );
    }

    /// Bytes travel as the `$bytes` tag, standard base64, and back; text
    /// that is no base64 leaves the map a map (grafeo's `roundtrip_bytes`).
    #[test]
    fn bytes_round_trip_as_base64() {
        let bytes = Value::Bytes(Arc::new([1_u8, 2, 3, 255]));
        let json = value_to_json(&bytes);
        assert_eq!(json, serde_json::json!({ "$bytes": "AQID/w==" }));
        assert_eq!(json_to_value(&json).unwrap(), bytes);
        let not_bytes = json_to_value(&serde_json::json!({ "$bytes": "not base64!" })).unwrap();
        assert!(matches!(not_bytes, Value::Map(_)), "{not_bytes:?}");
    }

    /// A float JSON cannot write goes as the `$float` tag, and the tag reads
    /// back from its text or a number; anything else leaves the map a map.
    #[test]
    fn floats_json_cannot_write_travel_as_float_tags() {
        for (float, text) in [
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            let json = value_to_json(&Value::Float64(float));
            assert_eq!(json, serde_json::json!({ "$float": text }));
            assert_eq!(json_to_value(&json).unwrap(), Value::Float64(float));
        }
        let nan = value_to_json(&Value::Float64(f64::NAN));
        assert_eq!(nan, serde_json::json!({ "$float": "NaN" }));
        assert!(matches!(json_to_value(&nan).unwrap(), Value::Float64(f) if f.is_nan()));
        for (json, float) in [
            (serde_json::json!({ "$float": 3 }), 3.0),
            (serde_json::json!({ "$float": 1.5 }), 1.5),
            (serde_json::json!({ "$float": "2.5" }), 2.5),
        ] {
            assert_eq!(
                json_to_value(&json).unwrap(),
                Value::Float64(float),
                "{json}"
            );
        }
        for json in [
            serde_json::json!({ "$float": "a lot" }),
            serde_json::json!({ "$float": true }),
            serde_json::json!({ "$float": 1.5, "other": 1 }),
        ] {
            assert!(
                matches!(json_to_value(&json).unwrap(), Value::Map(_)),
                "{json}"
            );
        }
    }

    fn term(term: grafeo_common::types::rdf::Term) -> Value {
        Value::RdfTerm(Arc::new(term))
    }

    /// Each kind of term as the `$term` tag, and back (grafeo's
    /// `rdf_terms_round_trip_as_term_tags`).
    #[test]
    fn rdf_terms_round_trip_as_term_tags() {
        use grafeo_common::types::rdf::Term;
        let xsd_date = "http://www.w3.org/2001/XMLSchema#date";
        let tagged = |term: serde_json::Value| serde_json::json!({ "$term": term });
        for (value, json) in [
            (
                term(Term::iri("http://example.org/Kraków")),
                tagged(serde_json::json!({"type": "uri", "value": "http://example.org/Kraków"})),
            ),
            (
                term(Term::blank("b0")),
                tagged(serde_json::json!({"type": "bnode", "value": "b0"})),
            ),
            (
                term(Term::literal("Apple")),
                tagged(serde_json::json!({"type": "literal", "value": "Apple"})),
            ),
            (
                term(Term::lang_literal("Pomme", "fr")),
                tagged(serde_json::json!({"type": "literal", "value": "Pomme", "xml:lang": "fr"})),
            ),
            (
                term(Term::typed_literal("2026-01-15", xsd_date)),
                tagged(serde_json::json!({
                    "type": "literal", "value": "2026-01-15", "datatype": xsd_date
                })),
            ),
        ] {
            assert_eq!(value_to_json(&value), json, "{value}");
            assert_eq!(json_to_value(&json).unwrap(), value, "{json}");
        }
        // A tag is read without the case of its language tag.
        assert_eq!(
            json_to_value(&tagged(
                serde_json::json!({"type": "literal", "value": "Pomme", "xml:lang": "FR"})
            ))
            .unwrap(),
            term(Term::lang_literal("Pomme", "fr"))
        );
        // A tag with a datatype of xsd:string is the simple literal.
        assert_eq!(
            json_to_value(&tagged(serde_json::json!({
                "type": "literal", "value": "Apple",
                "datatype": "http://www.w3.org/2001/XMLSchema#string"
            })))
            .unwrap(),
            term(Term::literal("Apple"))
        );
    }

    /// Only the `$term` tag alone, with content that makes a term, is one
    /// (grafeo's `maps_shaped_like_terms_stay_maps`).
    #[test]
    fn maps_shaped_like_terms_stay_maps() {
        for json in [
            serde_json::json!({"type": "uri", "value": "http://example.org/Paris"}),
            serde_json::json!({"type": "literal", "value": "Pomme", "xml:lang": "fr"}),
            serde_json::json!({"type": "bnode", "value": "b0"}),
            serde_json::json!({"$term": {"type": "uri", "value": "x"}, "other": 1}),
            serde_json::json!({"$term": {"type": "page", "value": "x"}}),
            serde_json::json!({"$term": {"type": "uri", "value": "x", "xml:lang": "en"}}),
            serde_json::json!({"$term": {"type": "uri", "value": "x", "extra": 1}}),
            serde_json::json!({"$term": "http://example.org/Paris"}),
        ] {
            let value = json_to_value(&json).unwrap();
            assert!(matches!(value, Value::Map(_)), "{json}");
            assert_eq!(value_to_json(&value), json, "{json}");
        }
    }

    #[test]
    fn query_response_includes_gql_status_when_non_success() {
        let mut result = QueryResult::from_rows(vec!["x".to_string()], vec![]).unwrap();
        result.gql_status = grafeo_common::utils::GqlStatus::from_str("02000").unwrap();
        let resp = query_result_to_response(&result);
        assert_eq!(resp.gql_status.as_deref(), Some("02000"));
    }

    #[test]
    fn value_to_json_vector() {
        let vec = Value::Vector(vec![1.0f32, 2.0, 3.0].into());
        let json = value_to_json(&vec);
        let arr = json.as_array().unwrap();
        assert_eq!(arr.len(), 3);
    }

    #[test]
    fn query_result_to_response_basic() {
        let result = QueryResult::from_rows(
            vec!["name".to_string()],
            vec![vec![Value::String("Alice".into())]],
        )
        .unwrap()
        .with_metrics(1.5, 10);
        let resp = query_result_to_response(&result);
        assert_eq!(resp.columns, vec!["name"]);
        assert_eq!(resp.rows.len(), 1);
        assert_eq!(resp.rows[0][0], serde_json::json!("Alice"));
        assert_eq!(resp.execution_time_ms, Some(1.5));
        assert_eq!(resp.rows_scanned, Some(10));
    }

    #[test]
    fn convert_json_params_none() {
        assert!(convert_json_params(None).unwrap().is_none());
    }

    #[test]
    fn params_are_plain_json() {
        let params = serde_json::json!({"name": "Alix", "age": 30, "score": 1.5, "tags": ["a"]});
        let map = convert_json_params(Some(&params)).unwrap().unwrap();
        assert_eq!(map["name"], Value::String("Alix".into()));
        assert_eq!(map["age"], Value::Int64(30));
        assert_eq!(map["score"], Value::Float64(1.5));
        assert_eq!(
            map["tags"],
            Value::List(vec![Value::String("a".into())].into())
        );
        let past_i64 = convert_json_params(Some(
            &serde_json::json!({"n": 9_223_372_036_854_775_808_u64}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            past_i64["n"],
            Value::Decimal(grafeo_common::types::Decimal::parse("9223372036854775808").unwrap())
        );
        let err = convert_json_params(Some(&serde_json::json!([1, 2]))).unwrap_err();
        assert!(
            err.to_string().contains("params must be an object"),
            "{err}"
        );
    }

    /// A timestamp goes out as grafeo's bindings send it, and comes back as a parameter.
    #[test]
    fn timestamps_travel_as_micros() {
        let ts = Value::Timestamp(grafeo_common::types::Timestamp::from_micros(
            1_705_314_600_000_000,
        ));
        let json = value_to_json(&ts);
        assert_eq!(
            json,
            serde_json::json!({"$timestamp_us": 1_705_314_600_000_000_i64})
        );
        assert_eq!(json_to_value(&json).unwrap(), ts);
        let before_epoch = Value::Timestamp(grafeo_common::types::Timestamp::from_micros(-1));
        assert_eq!(
            json_to_value(&value_to_json(&before_epoch)).unwrap(),
            before_epoch
        );
    }

    /// The other temporal tags read back as grafeo's bindings read them.
    #[test]
    fn temporal_tags_read_back() {
        let date = Value::Date(grafeo_common::types::Date::from_ymd(2024, 6, 15).unwrap());
        let time = Value::Time(grafeo_common::types::Time::from_hms(14, 30, 0).unwrap());
        let duration = Value::Duration(grafeo_common::types::Duration::new(1, 2, 0));
        for value in [date, time, duration] {
            assert_eq!(json_to_value(&value_to_json(&value)).unwrap(), value);
        }
        let zoned = serde_json::json!({"$zoned_datetime": "2024-06-15T10:30:00+05:30"});
        assert!(matches!(
            json_to_value(&zoned).unwrap(),
            Value::ZonedDatetime(_)
        ));
        // Unreadable content leaves the map a map.
        let not_a_date = json_to_value(&serde_json::json!({"$date": "not-a-date"})).unwrap();
        assert!(matches!(not_a_date, Value::Map(_)), "{not_a_date:?}");
    }

    /// A point of each system as the `$point` tag, and back, also inside a
    /// list (grafeo's `points_round_trip_as_point_tags`).
    #[test]
    fn points_round_trip_as_point_tags() {
        use grafeo_common::types::{Crs, Point};
        let point = |crs, x, y, z| Value::Point(Point::new(crs, x, y, z).unwrap());
        let json_to_value = |json: &serde_json::Value| json_to_value(json).unwrap();
        for (value, json) in [
            (
                point(Crs::Wgs84, 4.9041, 52.3676, None),
                serde_json::json!({"$point": {
                    "crs": "wgs-84", "longitude": 4.9041, "latitude": 52.3676
                }}),
            ),
            (
                point(Crs::Wgs84_3d, 6.8652, 45.8326, Some(4805.59)),
                serde_json::json!({"$point": {
                    "crs": "wgs-84-3d", "longitude": 6.8652, "latitude": 45.8326, "height": 4805.59
                }}),
            ),
            (
                point(Crs::Cartesian, 3.0, -0.5, None),
                serde_json::json!({"$point": {"crs": "cartesian", "x": 3.0, "y": -0.5}}),
            ),
            (
                point(Crs::Cartesian3d, 0.1, 0.2, Some(0.3)),
                serde_json::json!({"$point": {
                    "crs": "cartesian-3d", "x": 0.1, "y": 0.2, "z": 0.3
                }}),
            ),
        ] {
            assert_eq!(value_to_json(&value), json, "{value}");
            assert_eq!(json_to_value(&json), value, "{json}");
            let inside = Value::List(vec![value, Value::Null].into());
            assert_eq!(json_to_value(&value_to_json(&inside)), inside);
        }
        // The coordinates alone name the system, and integers are coordinates.
        assert_eq!(
            json_to_value(&serde_json::json!({"$point": {"x": 1, "y": 2}})),
            point(Crs::Cartesian, 1.0, 2.0, None)
        );
        assert_eq!(
            json_to_value(&serde_json::json!({"$point": {"latitude": 52, "longitude": 5}})),
            point(Crs::Wgs84, 5.0, 52.0, None)
        );
        // With a WGS84 system, `x` and `y` are degrees; the tag a point comes
        // back as has the names of its system. The name is read without case.
        for system in [
            serde_json::json!({"x": 5, "y": 52, "crs": "wgs-84"}),
            serde_json::json!({"x": 5, "y": 52, "crs": "WGS-84"}),
            serde_json::json!({"x": 5, "y": 52, "srid": 4326}),
        ] {
            let read = json_to_value(&serde_json::json!({"$point": system}));
            assert_eq!(read, point(Crs::Wgs84, 5.0, 52.0, None), "{system}");
            assert_eq!(
                value_to_json(&read),
                serde_json::json!({"$point": {"crs": "wgs-84", "longitude": 5.0, "latitude": 52.0}})
            );
        }
        for (srid, crs) in [
            (4979, Crs::Wgs84_3d),
            (7203, Crs::Cartesian),
            (9157, Crs::Cartesian3d),
        ] {
            let z = crs.is_3d().then_some(3.0);
            let mut content = serde_json::json!({"x": 1, "y": 2, "srid": srid});
            if let Some(z) = z {
                content["z"] = serde_json::json!(z);
            }
            assert_eq!(
                json_to_value(&serde_json::json!({"$point": content})),
                point(crs, 1.0, 2.0, z),
                "{srid}"
            );
        }
    }

    /// Only the `$point` tag alone, with content that makes a point, is one:
    /// a map of coordinates and a tag with anything else stay maps, and come
    /// back as they went in (grafeo's `maps_shaped_like_points_stay_maps`).
    #[test]
    fn maps_shaped_like_points_stay_maps() {
        for json in [
            serde_json::json!({"crs": "cartesian", "x": 1.0, "y": 2.0}),
            serde_json::json!({"$point": {"x": 1.0, "y": 2.0}, "name": "Paris"}),
            serde_json::json!({"$point": {"x": 1.0}}),
            serde_json::json!({"$point": {"x": 1.0, "y": null}}),
            serde_json::json!({"$point": {"x": 1.0, "y": 2.0, "note": "a"}}),
            serde_json::json!({"$point": {"x": 1.0, "latitude": 2.0}}),
            serde_json::json!({"$point": {"crs": "cartesian", "longitude": 1.0, "latitude": 2.0}}),
            serde_json::json!({"$point": {"crs": "wgs-84", "x": 1.0, "y": 2.0, "z": 3.0}}),
            serde_json::json!({"$point": {"longitude": 4.9, "latitude": 95.0}}),
            serde_json::json!({"$point": {"x": 1.0, "y": 2.0, "srid": 1234}}),
            serde_json::json!({"$point": [1.0, 2.0]}),
            serde_json::json!({"$point": "1 2"}),
        ] {
            let value = json_to_value(&json).unwrap();
            assert!(matches!(value, Value::Map(_)), "{json}");
            assert_eq!(value_to_json(&value), json, "{json}");
        }
    }

    #[test]
    fn query_response_carries_warnings_ordered_by_code() {
        use grafeo_common::utils::warning::{QueryWarning as EngineWarning, Warning};
        let mut result = make_result(1);
        assert_eq!(
            serde_json::to_value(query_result_to_response(&result)).unwrap()["warnings"],
            serde_json::json!([])
        );
        result.warnings = vec![
            EngineWarning::from(Warning::ZonedDatetimeLiteral),
            EngineWarning::from(Warning::ListPlus),
        ];
        let json = serde_json::to_value(query_result_to_response(&result)).unwrap();
        let warnings = json["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{json}");
        assert_eq!(warnings[0]["code"], "01X01");
        assert_eq!(warnings[0]["kind"], "deprecation");
        assert_eq!(warnings[1]["code"], "01X02");
        assert!(
            warnings[1]["message"].as_str().unwrap().contains("`||`"),
            "{json}"
        );
    }

    // --- Streaming tests ---

    use futures_util::StreamExt;

    fn make_result(num_rows: usize) -> QueryResult {
        QueryResult::from_rows(
            vec!["x".to_string()],
            (0..num_rows)
                .map(|i| vec![Value::Int64(i as i64)])
                .collect(),
        )
        .unwrap()
        .with_metrics(1.0, num_rows as u64)
    }

    /// Collects all chunks from a `StreamingQueryBody` into a single string.
    async fn collect_stream(mut stream: StreamingQueryBody) -> String {
        let mut chunks = Vec::new();
        while let Some(Ok(chunk)) = stream.next().await {
            chunks.push(chunk);
        }
        chunks.join("")
    }

    #[tokio::test]
    async fn streaming_empty_result_produces_valid_json() {
        let result = make_result(0);
        let expected = serde_json::to_string(&query_result_to_response(&result)).unwrap();
        let actual = collect_stream(StreamingQueryBody::new(result)).await;
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn streaming_matches_materialized_output() {
        let result = make_result(5);
        let expected = serde_json::to_string(&query_result_to_response(&result)).unwrap();
        let actual = collect_stream(StreamingQueryBody::new(result)).await;
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn streaming_gql_status_included_when_non_success() {
        let mut result = make_result(2);
        result.gql_status = grafeo_common::utils::GqlStatus::from_str("02000").unwrap();
        let expected = serde_json::to_string(&query_result_to_response(&result)).unwrap();
        let actual = collect_stream(StreamingQueryBody::new(result)).await;
        assert_eq!(actual, expected);
        assert!(actual.contains("\"gql_status\":\"02000\""));
    }

    #[tokio::test]
    async fn streaming_large_result_produces_multiple_chunks() {
        let result = make_result(2500);
        let mut stream = StreamingQueryBody::new(result);
        stream.batch_size = 1000;
        let mut chunk_count = 0;
        let mut full = String::new();
        while let Some(Ok(chunk)) = stream.next().await {
            chunk_count += 1;
            full.push_str(&chunk);
        }
        // Prefix + 3 row batches (1000+1000+500) + Suffix = 5 chunks
        assert_eq!(chunk_count, 5);
        // Verify valid JSON
        let parsed: serde_json::Value = serde_json::from_str(&full).unwrap();
        assert_eq!(parsed["rows"].as_array().unwrap().len(), 2500);
    }

    #[tokio::test]
    async fn streaming_warnings_match_materialized_output() {
        use grafeo_common::utils::warning::{QueryWarning as EngineWarning, Warning};
        let mut result = make_result(1);
        result.warnings = vec![EngineWarning::from(Warning::ListPlus)];
        let expected = serde_json::to_string(&query_result_to_response(&result)).unwrap();
        let actual = collect_stream(StreamingQueryBody::new(result)).await;
        assert_eq!(actual, expected);
        assert!(
            actual.contains(r#""warnings":[{"code":"01X02""#),
            "{actual}"
        );
    }

    #[tokio::test]
    async fn streaming_counters_match_materialized_output() {
        let mut result = make_result(1);
        result.counters.nodes_created = 1;
        result.counters.properties_set = 2;
        let expected = serde_json::to_string(&query_result_to_response(&result)).unwrap();
        let actual = collect_stream(StreamingQueryBody::new(result)).await;
        assert_eq!(actual, expected);
        assert!(
            actual.contains(r#""counters":{"nodes_created":1"#),
            "{actual}"
        );
    }

    #[test]
    fn query_response_omits_counters_for_reads() {
        let json = serde_json::to_value(query_result_to_response(&make_result(1))).unwrap();
        assert!(json.get("counters").is_none(), "{json}");
    }
}
