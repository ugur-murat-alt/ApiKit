//! Typed operation input, decoded once from whichever transport carried it.
use crate::{ApiError, ApiModel, ApiResult};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::{
    de::{
        value::StringDeserializer, DeserializeOwned, DeserializeSeed, IntoDeserializer, MapAccess,
        Visitor,
    },
    forward_to_deserialize_any, Deserializer, Serialize,
};
use serde_json::{value::RawValue, Error, Map, Value};

/// What an operation function may take as its second argument.
///
/// Every [`ApiModel`] that implements `Deserialize` qualifies, and its declared
/// rule check runs before the function. `()` ignores whatever was sent;
/// [`RawJson`] and [`serde_json::Value`] accept any document unchecked.
pub trait OperationInput: Sized + Send + 'static {
    /// `None` when the operation takes no input.
    fn schema() -> Option<Value>;
    fn decode(text: &str) -> Result<Self, Error>;
    #[doc(hidden)]
    fn decode_fields(fields: Fields) -> Result<Self, Error>;
    fn check(&self) -> ApiResult<()> {
        Ok(())
    }
}

impl<T: ApiModel + DeserializeOwned + Send + 'static> OperationInput for T {
    fn schema() -> Option<Value> {
        Some(crate::request_schema::<T>())
    }
    fn decode(text: &str) -> Result<Self, Error> {
        serde_json::from_str(text)
    }
    fn decode_fields(fields: Fields) -> Result<Self, Error> {
        T::deserialize(fields)
    }
    fn check(&self) -> ApiResult<()> {
        self.check_model()
    }
}

impl OperationInput for () {
    fn schema() -> Option<Value> {
        None
    }
    // An adapted protocol may hand over its whole message as the input.
    fn decode(_: &str) -> Result<Self, Error> {
        Ok(())
    }
    fn decode_fields(_: Fields) -> Result<Self, Error> {
        Ok(())
    }
}

impl OperationInput for Value {
    fn schema() -> Option<Value> {
        Some(Value::Bool(true))
    }
    fn decode(text: &str) -> Result<Self, Error> {
        serde_json::from_str(text)
    }
    fn decode_fields(fields: Fields) -> Result<Self, Error> {
        <Value as serde::Deserialize>::deserialize(fields)
    }
}

/// A JSON document kept as text. As input it is what the caller sent, as
/// output it is written without being parsed again.
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct RawJson(Box<RawValue>);

impl RawJson {
    /// Checks that `text` is one JSON document.
    pub fn new(text: String) -> Result<Self, Error> {
        RawValue::from_string(text).map(Self)
    }

    pub fn get(&self) -> &str {
        self.0.get()
    }
}

impl JsonSchema for RawJson {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "AnyJson".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        true.into()
    }
}

impl OperationInput for RawJson {
    fn schema() -> Option<Value> {
        Some(Value::Bool(true))
    }
    fn decode(text: &str) -> Result<Self, Error> {
        serde_json::from_str::<Box<RawValue>>(text).map(Self)
    }
    fn decode_fields(fields: Fields) -> Result<Self, Error> {
        serde_json::value::to_raw_value(&Value::decode_fields(fields)?).map(Self)
    }
}

pub(super) fn invalid_input(error: Error) -> ApiError {
    // serde messages can quote the rejected value. The position is public, the
    // message stays with the application as the private cause.
    let detail = if error.line() == 0 {
        "Operation input could not be accepted.".to_owned()
    } else {
        format!(
            "Operation input could not be accepted (line {}, column {}).",
            error.line(),
            error.column()
        )
    };
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", detail).with_source(error)
}

/// HTTP input assembled from path captures or query pairs (text) and a JSON
/// object body. Text is parsed when the target type asks for a number, a
/// boolean or a unit variant, so no schema is consulted at request time.
#[doc(hidden)]
pub struct Fields {
    text: std::vec::IntoIter<(String, String)>,
    body: serde_json::map::IntoIter,
    pending: Option<Pending>,
}

enum Pending {
    Text(String),
    Json(Value),
}

impl Fields {
    /// A name may arrive once. Letting a body field silently replace the path
    /// segment that was authorized would check one object and change another.
    pub(super) fn new(
        text: Vec<(String, String)>,
        body: Map<String, Value>,
    ) -> Result<Self, ApiError> {
        let repeated = text.iter().enumerate().any(|(index, (name, _))| {
            body.contains_key(name) || text[..index].iter().any(|(earlier, _)| earlier == name)
        });
        if repeated {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "An input field was supplied more than once.",
            ));
        }
        Ok(Self {
            text: text.into_iter(),
            body: body.into_iter(),
            pending: None,
        })
    }
}

impl<'de> MapAccess<'de> for Fields {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        let name = if let Some((name, value)) = self.text.next() {
            self.pending = Some(Pending::Text(value));
            name
        } else if let Some((name, value)) = self.body.next() {
            self.pending = Some(Pending::Json(value));
            name
        } else {
            return Ok(None);
        };
        let name: StringDeserializer<Error> = name.into_deserializer();
        seed.deserialize(name).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        match self.pending.take() {
            Some(Pending::Text(value)) => seed.deserialize(Text(value)),
            Some(Pending::Json(value)) => seed.deserialize(value),
            None => Err(serde::de::Error::custom("value requested before its key")),
        }
    }
}

impl<'de> Deserializer<'de> for Fields {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_map(self)
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }
    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct enum
        identifier ignored_any
    }
}

struct Text(String);

macro_rules! parsed {
    ($($method:ident => $visit:ident),+ $(,)?) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0.parse() {
                Ok(value) => visitor.$visit(value),
                // Report the type mismatch without echoing the value.
                Err(_) => Err(serde::de::Error::custom("text field has the wrong type")),
            }
        }
    )+};
}

impl<'de> Deserializer<'de> for Text {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_string(self.0)
    }
    parsed! {
        deserialize_bool => visit_bool,
        deserialize_i8 => visit_i8, deserialize_i16 => visit_i16,
        deserialize_i32 => visit_i32, deserialize_i64 => visit_i64,
        deserialize_u8 => visit_u8, deserialize_u16 => visit_u16,
        deserialize_u32 => visit_u32, deserialize_u64 => visit_u64,
        deserialize_f32 => visit_f32, deserialize_f64 => visit_f64,
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_enum(self.0.into_deserializer())
    }
    forward_to_deserialize_any! {
        i128 u128 char str string bytes byte_buf unit unit_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum Order {
        Newest,
        Oldest,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct Id(u64);

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Search {
        room: Id,
        order: Order,
        limit: Option<u16>,
        #[serde(default)]
        archived: bool,
        tags: Option<Vec<String>>,
    }

    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn text_and_body_fields_reach_one_typed_value() {
        let fields = Fields::new(
            pairs(&[("room", "7"), ("order", "newest"), ("limit", "20")]),
            object(json!({"archived": true, "tags": ["a"]})),
        )
        .unwrap();
        assert_eq!(
            Search::deserialize(fields).unwrap(),
            Search {
                room: Id(7),
                order: Order::Newest,
                limit: Some(20),
                archived: true,
                tags: Some(vec!["a".into()]),
            }
        );
    }

    #[test]
    fn repeated_names_unknown_fields_and_wrong_types_are_refused() {
        assert!(Fields::new(pairs(&[("room", "1")]), object(json!({"room": 2}))).is_err());
        assert!(Fields::new(pairs(&[("room", "1"), ("room", "2")]), Map::new()).is_err());
        for text in [
            pairs(&[("room", "secret"), ("order", "newest")]),
            pairs(&[("room", "1"), ("order", "sideways")]),
            pairs(&[("room", "1"), ("order", "oldest"), ("extra", "1")]),
            pairs(&[("order", "oldest")]),
        ] {
            let error = Search::deserialize(Fields::new(text, Map::new()).unwrap()).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
    }
}
