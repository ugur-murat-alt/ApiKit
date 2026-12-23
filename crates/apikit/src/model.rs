//! Rust model schemas use Schemars, not a second type reflection implementation.
use schemars::{generate::SchemaSettings, JsonSchema};
use serde_json::{json, Value};

/// A type that crosses the API boundary, with its schemas and its rule check.
pub trait ApiModel: JsonSchema {
    /// The application rule check the framework runs on a decoded operation
    /// input. The derive forwards it to the type's [`crate::Validate`]
    /// implementation, whether that came from `#[api_model(validate = path)]`
    /// or was written by hand, so registering an operation cannot skip a rule
    /// the type declares. For a generic type the derive only sees the
    /// attribute. HTTP extractors keep choosing through `ValidatedJson`.
    fn check_model(&self) -> crate::ApiResult<()> {
        Ok(())
    }
    fn request_schema() -> Value {
        request_schema::<Self>()
    }
    fn response_schema() -> Value {
        response_schema::<Self>()
    }
}

/// Deserialize and serialize representations can differ (Serde attributes).
pub fn request_schema<T: JsonSchema + ?Sized>() -> Value {
    generated::<T>(SchemaSettings::draft2020_12().for_deserialize())
}

pub fn response_schema<T: JsonSchema + ?Sized>() -> Value {
    generated::<T>(SchemaSettings::draft2020_12().for_serialize())
}

fn generated<T: JsonSchema + ?Sized>(settings: SchemaSettings) -> Value {
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    crate::contract::map_schema(&mut schema, &mut |object| {
        // Schemars' Rust numeric format names are not standard Draft 2020-12
        // formats. Preserve representable width constraints instead of disabling
        // the CLI's strict format verification globally.
        let bounds = match object.get("format").and_then(Value::as_str) {
            Some("int8") => Some((json!(i8::MIN), json!(i8::MAX))),
            Some("int16") => Some((json!(i16::MIN), json!(i16::MAX))),
            Some("int32") => Some((json!(i32::MIN), json!(i32::MAX))),
            Some("int64") => Some((json!(i64::MIN), json!(i64::MAX))),
            Some("uint8") => Some((json!(0), json!(u8::MAX))),
            Some("uint16") => Some((json!(0), json!(u16::MAX))),
            Some("uint32") => Some((json!(0), json!(u32::MAX))),
            Some("uint64") => Some((json!(0), json!(u64::MAX))),
            Some("uint") => Some((json!(0), json!(usize::MAX))),
            Some("int") => Some((json!(isize::MIN), json!(isize::MAX))),
            Some("int128" | "uint128" | "float" | "double") => {
                object.remove("format");
                None
            }
            _ => None,
        };
        if let Some((min, max)) = bounds {
            object.remove("format");
            object.entry("minimum").or_insert(min);
            object.entry("maximum").or_insert(max);
        }
    });
    schema
}
