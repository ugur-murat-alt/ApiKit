use crate::error::Problem;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductQuery {
    #[serde(default = "default_limit")]
    pub limit: u32,
    pub cursor: Option<String>,
    pub min_price: Option<i32>,
    #[serde(default)]
    pub sort: Direction,
}
#[derive(Default, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Asc,
    Desc,
}
impl Direction {
    pub fn descending(self) -> bool {
        matches!(self, Self::Desc)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default = "default_list_limit")]
    pub limit: u32,
    pub cursor: Option<String>,
}
fn default_limit() -> u32 {
    50
}
fn default_list_limit() -> u32 {
    20
}

#[derive(Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub limit: u32,
    pub next_cursor: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<K> {
    version: u8,
    scope: Value,
    key: K,
}
pub struct Cursor<K> {
    pub after: Option<K>,
    pub limit: u32,
    scope: Value,
}
impl<K: Serialize + DeserializeOwned> Cursor<K> {
    pub fn new(limit: u32, cursor: Option<&str>, scope: Value) -> Result<Self, Problem> {
        if !(1..=200).contains(&limit) {
            return Err(Problem::invalid());
        }
        let after = match cursor {
            None => None,
            Some(token) => {
                if token.is_empty()
                    || token.len() > 4096
                    || !token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                {
                    return Err(Problem::invalid());
                }
                let bytes = URL_SAFE_NO_PAD
                    .decode(token)
                    .map_err(|_| Problem::invalid())?;
                if bytes.len() > 3072 {
                    return Err(Problem::invalid());
                }
                let envelope: Envelope<K> =
                    serde_json::from_slice(&bytes).map_err(|_| Problem::invalid())?;
                if envelope.version != 1 || envelope.scope != scope {
                    return Err(Problem::invalid());
                }
                Some(envelope.key)
            }
        };
        Ok(Self {
            after,
            limit,
            scope,
        })
    }
    pub fn page<T>(
        &self,
        mut items: Vec<T>,
        key: impl Fn(&T) -> K,
        compare: impl Fn(&K, &K) -> Ordering,
    ) -> Result<Page<T>, Problem> {
        if items.len() > self.limit as usize + 1 {
            return Err(Problem::unavailable());
        }
        let mut previous = None;
        for item in &items {
            let current = key(item);
            if previous
                .as_ref()
                .or(self.after.as_ref())
                .is_some_and(|before| compare(before, &current) != Ordering::Less)
            {
                return Err(Problem::unavailable());
            }
            previous = Some(current);
        }
        let next_cursor = if items.len() > self.limit as usize {
            items.truncate(self.limit as usize);
            let envelope = Envelope {
                version: 1,
                scope: self.scope.clone(),
                key: key(items.last().ok_or_else(Problem::unavailable)?),
            };
            let encoded = serde_json::to_vec(&envelope).map_err(|_| Problem::unavailable())?;
            if encoded.len() > 3072 {
                return Err(Problem::unavailable());
            }
            Some(URL_SAFE_NO_PAD.encode(encoded))
        } else {
            None
        };
        Ok(Page {
            items,
            limit: self.limit,
            next_cursor,
        })
    }
}
