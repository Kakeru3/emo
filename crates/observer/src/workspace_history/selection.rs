//! The selection is the whole navigation state, so browser history and
//! reload neither advance time nor silently choose a different pass.
use super::archive::PROFILES;
use std::collections::BTreeMap;

pub const SLOTS: [&str; 4] = ["body", "intent", "receipt", "recall"];
pub const CONSUMERS: [&str; 5] = ["perception", "memory", "prediction", "action", "self_model"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub compare: bool,
    pub rev: usize,
    pub profile: &'static str,
    pub pass: usize,
    pub focus: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub point: Point,
    pub raw: Option<String>,
    pub find: Option<String>,
}

impl Point {
    pub fn query(self) -> String {
        let page = if self.compare { "compare" } else { "time" };
        format!(
            "?page={page}&rev={}&profile={}&pass={}&focus={}",
            self.rev, self.profile, self.pass, self.focus
        )
    }
}

impl Page {
    pub fn parse(query: Option<&str>, through: usize) -> Option<Self> {
        let Some(q) = query else {
            return Some(Self {
                point: Point {
                    compare: false,
                    rev: through,
                    profile: "OnePass",
                    pass: 1,
                    focus: "prediction",
                },
                raw: None,
                find: None,
            });
        };
        if q.len() > 512 {
            return None;
        }
        let mut params = BTreeMap::new();
        for entry in q.split('&') {
            let (name, value) = entry.split_once('=')?;
            if params.insert(name, value).is_some() {
                return None;
            }
        }
        let compare = match params.remove("page")? {
            "compare" => true,
            "time" => false,
            _ => return None,
        };
        let r = params.remove("rev")?;
        let rev = (1..=through).find(|n| n.to_string() == r)?;
        let name = params.remove("profile")?;
        let profile = PROFILES.into_iter().find(|&s| s == name)?;
        // This is a *requested* pass. OnePass × 2 is an explicit absence
        // when navigating or comparing, never an alias for pass 1.
        let pass = match params.remove("pass")? {
            "1" => 1,
            "2" => 2,
            _ => return None,
        };
        let item = params.remove("focus")?;
        let focus = SLOTS.into_iter().chain(CONSUMERS).find(|&s| s == item)?;
        let point = Point {
            compare,
            rev,
            profile,
            pass,
            focus,
        };
        let raw = params.remove("raw").map(str::to_owned);
        let find = params.remove("find").map(|s| s.replace("%3A", ":"));
        if !params.is_empty()
            || find.is_some() && (compare || raw.is_some())
            || find.as_ref().is_some_and(|s| {
                s.is_empty()
                    || s.len() > 128
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            })
            || raw.as_ref().is_some_and(|s| {
                !s.ends_with(".json")
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            })
        {
            return None;
        }
        Some(Self { point, raw, find })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_preserves_requested_absence() {
        let p = Point {
            compare: true,
            profile: "OnePass",
            pass: 2,
            rev: 6,
            focus: "recall",
        };
        assert_eq!(
            Page::parse(p.query().strip_prefix('?'), 6).unwrap().point,
            p
        );
        assert_eq!(Page::parse(None, 5).unwrap().point.rev, 5);
        let q = "page=time&rev=2&profile=TwoPass&pass=2&focus=body";
        assert_eq!(
            Page::parse(Some(&format!("{q}&find=action.x%3Ay")), 5)
                .unwrap()
                .find
                .as_deref(),
            Some("action.x:y")
        );
        for end in [
            "&pass=2",
            "&focus=body",
            "&extra=1",
            "&find=x&raw=a.json",
            "&raw=../a.json",
            "&find=x%00",
            "&find=",
            "&find=%26x",
            "&find=x&find=y",
            "&branch=other",
        ] {
            assert!(Page::parse(Some(&format!("{q}{end}")), 5).is_none());
        }
        for (k, v) in [
            ("rev=2", "rev=02"),
            ("rev=2", "rev=6"),
            ("rev=2", "rev=0"),
            ("body", "BODY"),
            ("TwoPass", "Branch"),
            ("pass=2", "pass=3"),
            ("pass=2", "pass=0"),
            ("page=time", "page=current"),
        ] {
            assert!(Page::parse(Some(&q.replace(k, v)), 5).is_none());
        }
    }
}
