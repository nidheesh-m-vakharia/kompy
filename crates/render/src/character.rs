//! Character sheets: one SVG holds a character's parts, poses, blink states
//! and mouth shapes as groups named by id, so every shot draws the same
//! character. Conventions (ids):
//!
//! - `poses` group: each child is a pose (`pose_wave` or `wave`); one shows.
//! - `mouths` group: each child is a mouth shape (`mouth_a` or `a`); one shows.
//! - `eyes_open` / `eyes_closed` groups: swapped by the blink amount.
//! - `pivot_<part>` circle: the point a part rotates around.
//! - `contact_<name>` circle: a point other layers can follow (a hand).
//!
//! Posing rewrites the SVG text (visibility and part rotations) and the
//! result is rasterized at the size it is shown, so close-ups stay sharp.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

/// What a character sheet offers.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Sheet {
    pub parts: Vec<String>,
    pub poses: Vec<String>,
    pub mouths: Vec<String>,
    pub blink: bool,
    pub contacts: Vec<String>,
    pub pivots: Vec<String>,
}

/// How to pose a character.
#[derive(Clone, Debug, Default)]
pub struct Posing {
    pub pose: String,
    pub mouth: String,
    /// 0 open .. 1 closed (closed from 0.5).
    pub blink: f64,
    /// Part id and degrees (clockwise, around `pivot_<part>`).
    pub rotations: Vec<(String, f64)>,
}

/// A posed sheet: SVG text to rasterize and contact points in the SVG's
/// root user units.
pub struct Posed {
    pub svg: String,
    pub contacts: BTreeMap<String, [f64; 2]>,
}

type M = [f64; 6]; // a b c d e f

fn mul(p: M, q: M) -> M {
    [
        p[0] * q[0] + p[2] * q[1],
        p[1] * q[0] + p[3] * q[1],
        p[0] * q[2] + p[2] * q[3],
        p[1] * q[2] + p[3] * q[3],
        p[0] * q[4] + p[2] * q[5] + p[4],
        p[1] * q[4] + p[3] * q[5] + p[5],
    ]
}

const IDENT: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn own_transform(n: roxmltree::Node) -> M {
    n.attribute("transform")
        .and_then(|t| t.parse::<svgtypes::Transform>().ok())
        .map(|t| [t.a, t.b, t.c, t.d, t.e, t.f])
        .unwrap_or(IDENT)
}

fn apply(m: M, p: [f64; 2]) -> [f64; 2] {
    [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]
}

fn centre(n: roxmltree::Node) -> [f64; 2] {
    let f = |a: &str| n.attribute(a).and_then(|v| v.trim_end_matches("px").parse::<f64>().ok()).unwrap_or(0.0);
    [f("cx"), f("cy")]
}

/// `n`'s centre in the coordinate system of `stop` (an ancestor), or of the
/// root when `stop` is None.
fn point_in(n: roxmltree::Node, stop: Option<roxmltree::NodeId>) -> [f64; 2] {
    let mut m = IDENT;
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Some(c.id()) == stop || !c.is_element() || c.has_tag_name("svg") {
            break;
        }
        m = mul(own_transform(c), m);
        cur = c.parent();
    }
    apply(m, centre(n))
}

fn hidden(n: roxmltree::Node) -> bool {
    n.ancestors().any(|a| a.attribute("display") == Some("none"))
}

fn strip<'a>(id: &'a str, prefix: &str) -> &'a str {
    id.strip_prefix(prefix).unwrap_or(id)
}

fn children_ids<'a>(doc: &'a roxmltree::Document, group: &str) -> Vec<(roxmltree::Node<'a, 'a>, String)> {
    doc.descendants()
        .find(|n| n.attribute("id") == Some(group))
        .map(|g| g.children().filter(|c| c.is_element()).filter_map(|c| c.attribute("id").map(|id| (c, id.to_string()))).collect())
        .unwrap_or_default()
}

const RESERVED: &[&str] = &["poses", "mouths", "eyes_open", "eyes_closed"];

pub fn inspect(svg: &str) -> Result<Sheet> {
    let doc = roxmltree::Document::parse(svg).context("parsing character sheet")?;
    let ids = |prefix: &str| -> Vec<String> {
        doc.descendants().filter_map(|n| n.attribute("id")).filter(|id| id.starts_with(prefix)).map(|id| id[prefix.len()..].to_string()).collect()
    };
    let poses: Vec<String> = children_ids(&doc, "poses").iter().map(|(_, id)| strip(id, "pose_").to_string()).collect();
    let mouths: Vec<String> = children_ids(&doc, "mouths").iter().map(|(_, id)| strip(id, "mouth_").to_string()).collect();
    let in_set = |n: roxmltree::Node| {
        n.parent().and_then(|p| p.attribute("id")).is_some_and(|p| p == "poses" || p == "mouths")
    };
    let parts = doc
        .descendants()
        .filter(|n| n.has_tag_name("g") && !in_set(*n))
        .filter_map(|n| n.attribute("id"))
        .filter(|id| !RESERVED.contains(id))
        .map(String::from)
        .collect();
    let mut contacts = ids("contact_");
    contacts.sort();
    contacts.dedup();
    Ok(Sheet {
        parts,
        poses,
        mouths,
        blink: doc.descendants().any(|n| n.attribute("id") == Some("eyes_closed")),
        contacts,
        pivots: ids("pivot_"),
    })
}

/// Text edits: (byte range, replacement), applied from the end.
struct Edits(Vec<(std::ops::Range<usize>, String)>);

impl Edits {
    fn set_attr(&mut self, n: roxmltree::Node, name: &str, value: String) {
        match n.attributes().find(|a| a.name() == name) {
            Some(a) => self.0.push((a.range_value(), value)),
            None => {
                // Right after `<tag`.
                let at = svg_tag_end(n, n.range().start + 1);
                self.0.push((at..at, format!(" {name}=\"{value}\"")));
            }
        }
    }

    fn apply(mut self, text: &str) -> String {
        self.0.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        let mut s = text.to_string();
        for (r, v) in self.0 {
            s.replace_range(r, &v);
        }
        s
    }
}

/// Position just after the element's (possibly prefixed) tag name.
fn svg_tag_end(n: roxmltree::Node, fallback: usize) -> usize {
    let doc = n.document().input_text();
    let start = n.range().start + 1;
    doc[start..].find(|c: char| c.is_whitespace() || c == '>' || c == '/').map(|i| start + i).unwrap_or(fallback)
}

pub fn pose(svg: &str, posing: &Posing) -> Result<Posed> {
    let doc = roxmltree::Document::parse(svg).context("parsing character sheet")?;
    let sheet = inspect(svg)?;
    let mut edits = Edits(Vec::new());
    let mut choose = |group: &str, prefix: &str, wanted: &str, what: &str, names: &[String]| -> Result<()> {
        let kids = children_ids(&doc, group);
        if kids.is_empty() {
            return Ok(());
        }
        let pick = if wanted.is_empty() { strip(&kids[0].1, prefix).to_string() } else { wanted.to_string() };
        if !kids.iter().any(|(_, id)| strip(id, prefix) == pick) {
            bail!("unknown {what} {pick:?}; this character has: {}", names.join(", "));
        }
        for (n, id) in kids {
            let show = strip(&id, prefix) == pick;
            edits.set_attr(n, "display", if show { "inline".into() } else { "none".into() });
        }
        Ok(())
    };
    choose("poses", "pose_", &posing.pose, "pose", &sheet.poses)?;
    choose("mouths", "mouth_", &posing.mouth, "mouth shape", &sheet.mouths)?;
    let closed = posing.blink >= 0.5;
    for (id, show) in [("eyes_open", !closed), ("eyes_closed", closed)] {
        if let Some(n) = doc.descendants().find(|n| n.attribute("id") == Some(id)) {
            edits.set_attr(n, "display", if show { "inline".into() } else { "none".into() });
        }
    }
    // Pivot and contact markers are guides, not art.
    for n in doc.descendants().filter(|n| n.attribute("id").is_some_and(|id| id.starts_with("pivot_") || id.starts_with("contact_"))) {
        edits.set_attr(n, "visibility", "hidden".into());
    }
    for (part, deg) in &posing.rotations {
        if part.is_empty() || *deg == 0.0 {
            continue;
        }
        let Some(n) = doc.descendants().find(|n| n.attribute("id") == Some(part.as_str())) else {
            bail!("unknown part {part:?}; this character has: {}", sheet.parts.join(", "));
        };
        let parent = n.parent().map(|p| p.id());
        let pivot = match doc.descendants().find(|p| p.attribute("id") == Some(&format!("pivot_{part}"))) {
            Some(p) => point_in(p, parent),
            None => bail!("part {part:?} has no pivot; add a circle with id \"pivot_{part}\" where it should rotate"),
        };
        let existing = n.attribute("transform").unwrap_or("");
        edits.set_attr(n, "transform", format!("rotate({deg} {} {}) {existing}", pivot[0], pivot[1]).trim_end().to_string());
    }
    let posed = edits.apply(svg);
    // Contact points from the posed text, skipping hidden poses.
    let pdoc = roxmltree::Document::parse(&posed).context("re-parsing posed character")?;
    let mut contacts = BTreeMap::new();
    for n in pdoc.descendants() {
        if let Some(name) = n.attribute("id").and_then(|id| id.strip_prefix("contact_"))
            && !hidden(n)
            && !contacts.contains_key(name)
        {
            contacts.insert(name.to_string(), point_in(n, None));
        }
    }
    Ok(Posed { svg: posed, contacts })
}

/// Root user units -> SVG pixel units (viewBox mapping), given the SVG's
/// size in pixels.
pub fn user_to_px(svg: &str, size: (f64, f64), p: [f64; 2]) -> [f64; 2] {
    let vb = roxmltree::Document::parse(svg).ok().and_then(|d| {
        let v: Vec<f64> = d.root_element().attribute("viewBox")?.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
        (v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).then(|| [v[0], v[1], v[2], v[3]])
    });
    match vb {
        Some([x, y, w, h]) => [(p[0] - x) * size.0 / w, (p[1] - y) * size.1 / h],
        None => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = include_str!("../../../assets/sample_character.svg");

    #[test]
    fn inspects_the_sample_sheet() {
        let s = inspect(SHEET).unwrap();
        assert_eq!(s.poses, vec!["idle", "wave"]);
        assert!(s.mouths.contains(&"rest".to_string()) && s.mouths.contains(&"o".to_string()));
        assert!(s.blink);
        assert!(s.contacts.contains(&"hand_r".to_string()));
        assert!(s.parts.contains(&"head".to_string()));
    }

    #[test]
    fn posing_moves_contacts_and_validates_names() {
        let idle = pose(SHEET, &Posing { pose: "idle".into(), ..Default::default() }).unwrap();
        let wave = pose(SHEET, &Posing { pose: "wave".into(), ..Default::default() }).unwrap();
        let (a, b) = (idle.contacts["hand_r"], wave.contacts["hand_r"]);
        assert!(b[1] < a[1] - 20.0, "the waving hand is raised: {a:?} -> {b:?}");
        // Rotating the head around its pivot moves a point on the head.
        let turned = pose(SHEET, &Posing { pose: "idle".into(), rotations: vec![("head".into(), 90.0)], ..Default::default() }).unwrap();
        assert!(turned.svg.contains("rotate(90"));
        let e = pose(SHEET, &Posing { pose: "dance".into(), ..Default::default() }).err().unwrap().to_string();
        assert!(e.contains("idle, wave"), "{e}");
        let e = pose(SHEET, &Posing { mouth: "zz".into(), ..Default::default() }).err().unwrap().to_string();
        assert!(e.contains("rest"), "{e}");
        // Exactly one pose and one mouth show.
        let doc = roxmltree::Document::parse(&wave.svg).unwrap();
        let shown = |g: &str| children_ids(&doc, g).iter().filter(|(n, _)| n.attribute("display") != Some("none")).count();
        assert_eq!(shown("poses"), 1);
        assert_eq!(shown("mouths"), 1);
    }
}
