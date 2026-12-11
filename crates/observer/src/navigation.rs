//! A reflection's two independent visibility bounds travel with its ordinary links.
use crate::{Error, Result, revision};
use chrono::NaiveDateTime;

#[derive(Clone, Copy, Default)]
pub struct Links<'a> {
    point: Option<(i64, &'a str)>,
}
pub fn utc(s: &str) -> bool {
    const FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.6fZ";
    s.len() == 27
        && NaiveDateTime::parse_from_str(s, FORMAT).is_ok_and(|v| v.format(FORMAT).to_string() == s)
}
impl<'a> Links<'a> {
    pub fn from_query(limit: Option<i64>, at: Option<&'a str>) -> Result<Self> {
        match (limit, at) {
            (None, None) => Ok(Self::default()),
            (Some(cap), Some(at)) if utc(at) => Ok(Self {
                point: Some((revision(cap)?, at)),
            }),
            _ => Err(Error::Bad),
        }
    }
    pub fn cap(self) -> Option<i64> {
        self.point.map(|p| p.0)
    }
    /// The UTC format and cap are validated before interpolation. Encoded separators are for HTML.
    pub fn query(self, has_parameters: bool) -> String {
        self.point.map_or_else(String::new, |(rev, at)| {
            let join = if has_parameters { "&amp;" } else { "?" };
            format!("{join}limit={rev}&amp;at={at}")
        })
    }
    pub fn reflection(self, current: Option<i64>) -> String {
        match (self.point, current) {
            (Some((rev, at)), _) => format!("/reflections?rev={rev}&amp;at={at}"),
            (None, Some(rev)) => format!("/reflections?rev={rev}"),
            _ => "/reflections".into(),
        }
    }
    pub fn fields(self) -> String {
        self.point.map_or_else(String::new,|(rev,at)|format!(r#"<input type="hidden" name="limit" value="{rev}"><input type="hidden" name="at" value="{at}">"#))
    }
}
