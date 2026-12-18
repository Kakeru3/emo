use std::collections::BTreeMap;

pub const SERIES: [&str; 4] = ["current", "fast", "mid", "slow"];
pub const CONDITIONS: [&str; 3] = ["uncalibrated", "calibration_assumed", "different_nutrition"];
pub const READS: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "X"];
pub const COMPONENTS: [&str; 12] = [
    "relevance",
    "anticipated_gain",
    "anticipated_loss",
    "controllability",
    "uncertainty",
    "progress_block",
    "obligation_gap",
    "self_discrepancy",
    "approach_pull",
    "avoidance_pull",
    "expected_reciprocity",
    "recent_prediction_error",
];
pub const AXES: [&str; 8] = [
    "body_balance",
    "safety",
    "mastery",
    "learning_progress",
    "relationship",
    "commitment",
    "agency",
    "project",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub condition: usize,
    pub rev: usize,
    pub component: usize,
    pub series: usize,
}
pub const LAST: Point = Point {
    condition: 0,
    rev: 15,
    component: 0,
    series: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Point(Point),
    Compare(Point, usize, usize),
    Promise(usize, usize),
}
fn choice(v: &str, all: &[&str]) -> Option<usize> {
    all.iter().position(|item| *item == v)
}
fn rev(v: &str) -> Option<usize> {
    (2..=15).find(|r| r.to_string() == v)
}
impl Page {
    // All names and values are plain ASCII tokens. Reject aliases, escapes
    // and ignored controls, including on otherwise valid selections.
    pub fn parse(query: Option<&str>) -> Option<Self> {
        let Some(q) = query else {
            return Some(Self::Point(LAST));
        };
        let mut fields = BTreeMap::new();
        for pair in q.split('&') {
            let (k, v) = pair.split_once('=')?;
            if fields.insert(k, v).is_some() {
                return None;
            }
        }
        let page = match fields.remove("page")? {
            "promise" => Self::Promise(
                choice(fields.remove("left")?, &READS)?,
                choice(fields.remove("right")?, &READS)?,
            ),
            mode @ ("point" | "compare") => {
                let a = Point {
                    condition: choice(fields.remove("condition")?, &CONDITIONS)?,
                    rev: rev(fields.remove("rev")?)?,
                    component: choice(fields.remove("component")?, &COMPONENTS)?,
                    series: choice(fields.remove("series")?, &SERIES)?,
                };
                if mode == "point" {
                    Self::Point(a)
                } else {
                    Self::Compare(
                        a,
                        choice(fields.remove("other")?, &CONDITIONS)?,
                        rev(fields.remove("at")?)?,
                    )
                }
            }
            _ => return None,
        };
        fields.is_empty().then_some(page)
    }
    pub fn query(self) -> String {
        match self {
            Self::Promise(l, r) => format!("?page=promise&left={}&right={}", READS[l], READS[r]),
            Self::Point(p) | Self::Compare(p, _, _) => {
                let tail = if let Self::Compare(_, c, r) = self {
                    format!("compare&other={}&at={r}", CONDITIONS[c])
                } else {
                    "point".into()
                };
                format!(
                    "?page={tail}&condition={}&rev={}&component={}&series={}",
                    CONDITIONS[p.condition], p.rev, COMPONENTS[p.component], SERIES[p.series]
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_read_and_comparison_round_trip() {
        for p in [
            Page::Point(LAST),
            Page::Compare(Point { rev: 2, ..LAST }, 2, 15),
            Page::Promise(5, 7),
            Page::Promise(7, 5),
        ] {
            assert_eq!(Some(p), Page::parse(p.query().strip_prefix('?')));
        }
    }
    #[test]
    fn reject_incomplete_duplicate_or_encoded_fields() {
        let q = Page::Point(LAST).query();
        for invalid in [
            "",
            "page=point",
            "page=promise&left=G&right=H",
            "page=promise&left=A&right=B&rev=3",
            "page=promise&left=A&right=%58",
            "page=promise&left=A&right=%ZZ",
            "page=compare",
            "page=point&condition=",
        ] {
            assert!(Page::parse(Some(invalid)).is_none());
        }
        for invalid in [
            "0",
            "1",
            "02",
            "16",
            "-2",
            "+5",
            "2%00",
            "18446744073709551616",
            "2&rev=2",
            "2&other=1",
            "2&x=y",
            "",
        ] {
            assert!(Page::parse(Some(&q[1..].replace("15", invalid))).is_none());
        }
    }
}
