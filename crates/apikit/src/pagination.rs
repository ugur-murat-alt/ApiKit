use crate::{ApiError, ApiResult, Validate};
use serde::{Deserialize, Serialize};

/// Offset pagination only. Application must supply deterministic ordering.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u64,
}
fn default_limit() -> u32 {
    50
}
impl Validate for PageQuery {
    fn validate(&self) -> ApiResult<()> {
        if !(1..=200).contains(&self.limit) || self.offset > 1_000_000 {
            return Err(ApiError::invalid(
                "limit must be 1..=200 and offset at most 1000000",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub offset: u64,
    pub limit: u32,
    pub next_offset: Option<u64>,
}
impl<T> Page<T> {
    /// Pass at most limit + 1 ordered rows, with the extra row as continuation evidence.
    pub fn from_overfetch(mut items: Vec<T>, query: PageQuery) -> ApiResult<Self> {
        query.validate()?;
        let limit = query.limit as usize;
        if items.len() > limit + 1 {
            return Err(ApiError::internal());
        }
        let next_offset =
            if items.len() > limit && query.offset + u64::from(query.limit) <= 1_000_000 {
                Some(query.offset + u64::from(query.limit))
            } else {
                None
            };
        items.truncate(limit);
        Ok(Self {
            items,
            offset: query.offset,
            limit: query.limit,
            next_offset,
        })
    }
}
