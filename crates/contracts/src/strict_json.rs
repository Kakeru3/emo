//! Read tokens once, preserving decimal literals and decoded member names.
use json_event_parser::{JsonEvent, SliceJsonParser};
use serde::de::Error as _;
use serde_json::{Error, Map, Number, Value};

fn next<'a>(tokens: &mut SliceJsonParser<'a>) -> Result<JsonEvent<'a>, Error> {
    tokens
        .next()
        .ok_or_else(|| Error::custom("unexpected end of JSON"))?
        .map_err(Error::custom)
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Value, Error> {
    if bytes.starts_with(b"\xef\xbb\xbf") {
        return Err(Error::custom("unexpected UTF-8 byte order mark"));
    }
    let mut tokens = SliceJsonParser::new(bytes);
    let root = next(&mut tokens)?;
    let value = read_value(root, &mut tokens, 0)?;
    match tokens.next() {
        None => Ok(value),
        Some(Err(error)) => Err(Error::custom(error)),
        Some(Ok(_)) => Err(Error::custom("trailing JSON value")),
    }
}

fn read_value<'a>(
    event: JsonEvent<'a>,
    tokens: &mut SliceJsonParser<'a>,
    depth: usize,
) -> Result<Value, Error> {
    if depth >= 128 {
        return Err(Error::custom("JSON nesting limit exceeded"));
    }
    match event {
        JsonEvent::Null => Ok(Value::Null),
        JsonEvent::Boolean(value) => Ok(value.into()),
        JsonEvent::String(value) => Ok(value.into_owned().into()),
        JsonEvent::Number(literal) => {
            // Keep the decimal spelling for exact JSON Schema range and integer checks.
            // Reject overflow to infinity before the value enters numerical consumers.
            let number: Number = literal.parse()?;
            if number.as_f64().is_none() {
                return Err(Error::custom("number outside finite f64 range"));
            }
            Ok(Value::Number(number))
        }
        JsonEvent::StartArray => {
            let mut items = Vec::new();
            loop {
                let item = next(tokens)?;
                if item == JsonEvent::EndArray {
                    return Ok(Value::Array(items));
                }
                items.push(read_value(item, tokens, depth + 1)?);
            }
        }
        JsonEvent::StartObject => {
            let mut fields = Map::new();
            loop {
                match next(tokens)? {
                    JsonEvent::EndObject => return Ok(Value::Object(fields)),
                    JsonEvent::ObjectKey(name) => {
                        if fields.contains_key(name.as_ref()) {
                            return Err(Error::custom(format!("duplicate member {name:?}")));
                        }
                        fields.insert(
                            name.into_owned(),
                            read_value(next(tokens)?, tokens, depth + 1)?,
                        );
                    }
                    _ => return Err(Error::custom("expected object member")),
                }
            }
        }
        _ => Err(Error::custom("expected JSON value")),
    }
}
