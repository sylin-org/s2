//! S² owns the tagged response. LinqR owns query rows and binary projections.
use crate::{S2Engine, S2Error, S2Response, WireFormat};
use linqr_wire::{WireResponse, WireSeekPage};

use serde::{Deserialize, Deserializer, de::DeserializeOwned};

impl S2Response {
    /// Compact, unframed JSON for the HTTP and fleet boundary.
    pub fn json_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }

    /// CLI presentation and MCP text share the HTTP envelope.
    pub fn json_text(&self, pretty: bool) -> serde_json::Result<String> {
        if pretty {
            serde_json::to_string_pretty(self)
        } else {
            serde_json::to_string(self)
        }
    }

    pub fn from_json(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes)
    }
}

/// Serde buffers internally tagged enums in a format-neutral representation.
/// It loses JSON's numeric map keys (snapshot PIDs) and treats arbitrary-
/// precision decimals as maps. Restore JSON semantics at the typed payload
/// boundary, including inside batches and fleet results. Leave row values,
/// opaque evidence, and the enclosing response on their normal decode path.
pub(super) fn payload<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

/// Frame a single document, including watch events.
pub fn encode_document(
    doc: &impl serde::Serialize,
    format: WireFormat,
) -> serde_json::Result<Vec<u8>> {
    if format == WireFormat::Ndjson {
        let mut bytes = serde_json::to_vec(doc)?;
        bytes.push(b'\n');
        return Ok(bytes);
    }
    debug_assert!(matches!(format, WireFormat::Cbor | WireFormat::CborSeq));
    Ok(linqr_codec::wire::cbor::encode_cbor_seq_item(
        &serde_json::to_value(doc)?,
    ))
}

impl S2Engine {
    /// Shared finite wire boundary. Callers own presentation, media and streaming.
    pub fn encode_finite(
        &self,
        response: S2Response,
        format: WireFormat,
    ) -> Result<(&'static str, Vec<u8>), S2Error> {
        use S2Response::{Card, QueryPage, QueryResult, ScalarCount, ScalarExists};
        use WireFormat::{ProtoSchema, Protobuf, Sse};
        use linqr_codec::WireFraming::{BareRows, TaggedAnswer};
        let error = |e: serde_json::Error| S2Error::Adapter(e.to_string());
        let mime = format.as_mime();
        let answer = match (format, response) {
            (WireFormat::Json | WireFormat::MultipartMixedReplace, r) => {
                return Ok(("application/json", r.json_bytes().map_err(error)?));
            }
            (Protobuf, Card(card)) => {
                return Ok((
                    mime,
                    self.encode_rows_for(
                        "system.host.card",
                        &[serde_json::to_value(card).map_err(error)?],
                        format,
                    )?,
                ));
            }
            (Protobuf, QueryResult { domain, rows, .. }) => {
                return Ok((mime, self.encode_rows_for(&domain, &rows, format)?));
            }
            (Protobuf | ProtoSchema, _) => {
                return Err(S2Error::Parse {
                    message: "Protobuf requires a typed entity query result".into(),
                    hint: "Query a typed domain or use CBOR.".into(),
                });
            }
            (_, QueryResult { rows, .. }) => WireResponse::Rows(rows),
            (
                _,
                QueryPage {
                    rows,
                    next_cursor,
                    has_more,
                    ..
                },
            ) => WireResponse::Page(WireSeekPage {
                items: rows,
                next_cursor,
                has_more,
            }),
            (_, ScalarCount { count, .. }) => WireResponse::Count(count),
            (_, ScalarExists { exists, .. }) => WireResponse::Exists(exists),

            (Sse, r) => return Ok(("application/json", r.json_bytes().map_err(error)?)),
            (_, r) => return Ok((mime, encode_document(&r, format).map_err(error)?)),
        };
        let mut bytes = Vec::new();
        let framing = if format == Sse {
            TaggedAnswer
        } else {
            BareRows
        };
        format
            .write_with(&answer, framing, &mut bytes)
            .map_err(|e| S2Error::Adapter(e.to_string()))?;
        Ok((mime, bytes))
    }
}
