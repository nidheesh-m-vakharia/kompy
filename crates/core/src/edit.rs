//! Editorial operations on strips: split, ripple delete and trim, slip,
//! roll, speed, reverse and freeze. Each one reads the project and returns
//! a batch of ordinary commands, so it applies (and undoes) as one step
//! wherever it is called from: the app, the agent or a script.
//!
//! Strip timing: a strip shows its source in `[start, end)`, starting at
//! source frame `start - offset` and advancing by its `speed` param (see
//! `Node::strip_source_frame`). Edits keep what is on screen where the edit
//! does not mean to change it: a split or a roll leaves every frame showing
//! the same source frame as before.

use std::collections::BTreeMap;

use crate::anim::Param;
use crate::audio::AudioClip;
use crate::command::Command;
use crate::model::{Node, Project, TimeRange, new_id};
use crate::value::Value;

pub type EditResult = Result<Command, String>;

/// Which end of a strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// A strip and the stack it is a layer of.
struct Placed<'a> {
    strip: &'a Node,
    stack: &'a Node,
    time: TimeRange,
}

fn placed<'a>(p: &'a Project, strip: &str) -> Result<Placed<'a>, String> {
    let n = p.find(strip).ok_or_else(|| format!("no node with id or name {strip:?}"))?;
    if n.kind != "strip" {
        return Err(format!("{} ({}) is a {} node; editorial operations work on strips (the layers of a stack)", n.id, n.name, n.kind));
    }
    let stack = p.parent_stack(&n.id).ok_or_else(|| format!("strip {} ({}) is not a layer of any stack", n.id, n.name))?;
    let time = n.time.unwrap_or(TimeRange { start: 0, end: p.stack_length(stack), offset: 0 });
    Ok(Placed { strip: n, stack, time })
}

/// The offset that makes a strip starting at `start` show the same source
/// frame there as `strip` does now (so moving a start trims, whatever the
/// speed).
fn offset_keeping(strip: &Node, start: i64) -> i64 {
    start - strip.strip_source_frame(start)
}

fn set_time(strip: &Node, time: TimeRange) -> Command {
    Command::SetTimeRange { node: strip.id.clone(), time: Some(time) }
}

/// Layers of `stack` in order (`layers.0` first): (index, node id).
fn layers(stack: &Node) -> Vec<(usize, String)> {
    let mut v: Vec<(usize, String)> =
        stack.inputs.iter().filter_map(|(k, l)| k.strip_prefix("layers.")?.parse().ok().map(|i| (i, l.node.clone()))).collect();
    v.sort();
    v
}

/// Commands that put `new` right after `after` in `stack`'s layers,
/// renumbering the rest so the order is otherwise unchanged.
fn insert_layer_after(stack: &Node, after: &str, new: &str) -> Vec<Command> {
    let order = layers(stack);
    let mut ids: Vec<String> = order.iter().map(|(_, id)| id.clone()).collect();
    let at = ids.iter().position(|id| id == after).map_or(ids.len(), |i| i + 1);
    ids.insert(at, new.to_string());
    let mut cmds: Vec<Command> = order.iter().map(|(i, _)| Command::Disconnect { node: stack.id.clone(), port: format!("layers.{i}") }).collect();
    cmds.extend(ids.into_iter().enumerate().map(|(i, from)| Command::Connect { from, to: stack.id.clone(), port: format!("layers.{i}") }));
    cmds
}

/// Commands shifting by `delta` everything after `from` on the stack's
/// clock: the other strips of the stack that start at or after it and,
/// when the stack runs on project time (it is not inside another strip),
/// markers and free audio clips there too (keys and clips attached to a
/// marker move with it).
fn ripple(p: &Project, stack: &Node, except: &str, from: i64, delta: i64) -> Vec<Command> {
    if delta == 0 {
        return vec![];
    }
    let mut cmds = vec![];
    for (_, id) in layers(stack) {
        let Some(n) = p.nodes.get(&id).filter(|n| n.id != except && n.kind == "strip") else { continue };
        if let Some(t) = n.time.filter(|t| t.start >= from) {
            cmds.push(set_time(n, TimeRange { start: t.start + delta, end: t.end + delta, offset: t.offset + delta }));
        }
    }
    if p.holder_strip(&stack.id).is_none() {
        for (name, m) in p.markers.iter().filter(|(_, m)| m.frame >= from) {
            cmds.push(Command::SetMarker { name: name.clone(), frame: m.frame + delta, note: None });
        }
        let free = |c: &&AudioClip| c.marker.is_none() && c.start >= from;
        for c in p.audio.iter().filter(free) {
            cmds.push(Command::MoveAudio { clip: c.id.clone(), start: c.start + delta, marker: None });
        }
    }
    cmds
}

/// Splits a strip at `frame` into two that together show exactly what it
/// did: the second is a copy (same source, params and speed) starting at
/// `frame`, placed right behind the first in the stack. The fade-in stays
/// on the first part and the fade-out on the second.
pub fn split(p: &Project, strip: &str, frame: i64) -> EditResult {
    let Placed { strip, stack, time } = placed(p, strip)?;
    if frame <= time.start || frame >= time.end {
        return Err(format!("frame {frame} is not inside strip {} ({}..{}); split between its first and last frame", strip.id, time.start, time.end));
    }
    let right = new_id("n");
    let mut params: BTreeMap<String, Param> = strip.params.clone();
    params.insert("fade_in".into(), Param::Static(Value::Number(0.0)));
    let source = strip.inputs.get("source").map(|l| l.node.clone());
    let mut cmds = vec![
        Command::AddNode {
            kind: "strip".into(),
            id: Some(right.clone()),
            name: None,
            position: Some([strip.position[0] + 200.0, strip.position[1]]),
            params,
            inputs: source.into_iter().map(|s| ("source".to_string(), s)).collect(),
        },
        Command::SetTimeRange { node: right.clone(), time: Some(TimeRange { start: frame, end: time.end, offset: offset_keeping(strip, frame) }) },
        set_time(strip, TimeRange { end: frame, ..time }),
        Command::SetParam { node: strip.id.clone(), param: "fade_out".into(), value: Param::Static(Value::Number(0.0)) },
    ];
    cmds.extend(insert_layer_after(stack, &strip.id, &right));
    Ok(Command::Batch { commands: cmds })
}

/// Removes a strip and closes the gap: later strips on its stack (and,
/// on project time, markers and free audio clips) move back by its length.
pub fn ripple_delete(p: &Project, strip: &str) -> EditResult {
    let Placed { strip, stack, time } = placed(p, strip)?;
    let mut cmds = vec![Command::DeleteNode { node: strip.id.clone() }];
    cmds.extend(ripple(p, stack, &strip.id, time.end, -(time.end - time.start)));
    Ok(Command::Batch { commands: cmds })
}

/// Moves one edge of a strip to `frame` and moves everything after it by
/// the same amount, so no gap opens or overlap forms. Trimming the start
/// keeps the strip where it begins and drops (or brings back) source at
/// its head.
pub fn ripple_trim(p: &Project, strip: &str, edge: Edge, frame: i64) -> EditResult {
    let Placed { strip, stack, time } = placed(p, strip)?;
    let mut cmds = vec![];
    match edge {
        Edge::End => {
            if frame <= time.start {
                return Err(format!("end {frame} must be after the strip's start ({})", time.start));
            }
            cmds.push(set_time(strip, TimeRange { end: frame, ..time }));
            cmds.extend(ripple(p, stack, &strip.id, time.end, frame - time.end));
        }
        Edge::Start => {
            if frame >= time.end {
                return Err(format!("start {frame} must be before the strip's end ({})", time.end));
            }
            // Show from the new head, still beginning at the old start.
            let d = frame - time.start;
            let offset = offset_keeping(strip, frame) - d;
            cmds.push(set_time(strip, TimeRange { start: time.start, end: time.end - d, offset }));
            cmds.extend(ripple(p, stack, &strip.id, time.end, -d));
        }
    }
    Ok(Command::Batch { commands: cmds })
}

/// Slips the source inside a strip's window by `frames`: the window stays,
/// and every frame shows the source `frames` later (negative: earlier).
pub fn slip(p: &Project, strip: &str, frames: i64) -> EditResult {
    let Placed { strip, time, .. } = placed(p, strip)?;
    Ok(set_time(strip, TimeRange { offset: time.offset - frames, ..time }))
}

/// Moves the cut between a strip and the strip that starts where it ends
/// (on the same stack) to `frame`: one gets longer, the other shorter, and
/// both keep showing the same source at every frame they still cover.
pub fn roll(p: &Project, strip: &str, frame: i64) -> EditResult {
    let Placed { strip, stack, time } = placed(p, strip)?;
    let next = layers(stack)
        .into_iter()
        .filter_map(|(_, id)| p.nodes.get(&id))
        .find(|n| n.id != strip.id && n.kind == "strip" && n.time.is_some_and(|t| t.start == time.end))
        .ok_or_else(|| format!("no strip on the same stack starts where {} ends (frame {}); roll moves a cut between two adjacent strips", strip.id, time.end))?;
    let nt = next.time.unwrap();
    if frame <= time.start || frame >= nt.end {
        return Err(format!("the cut must stay inside both strips: between {} and {}", time.start + 1, nt.end - 1));
    }
    Ok(Command::Batch {
        commands: vec![
            set_time(strip, TimeRange { end: frame, ..time }),
            set_time(next, TimeRange { start: frame, end: nt.end, offset: offset_keeping(next, frame) }),
        ],
    })
}

/// Sets a strip's speed (1 normal, 0.5 slow, 2 fast, negative reverse, 0
/// freeze). The window stays; the frame shown at its start stays unless
/// `source_in` names another.
pub fn set_speed(p: &Project, strip: &str, speed: f64, source_in: Option<i64>) -> EditResult {
    let Placed { strip, time, .. } = placed(p, strip)?;
    if !speed.is_finite() || speed.abs() > 16.0 {
        return Err(format!("speed {speed} is out of range; use -16 to 16 (1 normal, -1 reverse, 0 freeze)"));
    }
    let mut cmds = vec![Command::SetParam { node: strip.id.clone(), param: "speed".into(), value: Param::Static(Value::Number(speed)) }];
    if let Some(src) = source_in {
        cmds.push(set_time(strip, TimeRange { offset: time.start - src, ..time }));
    }
    Ok(Command::Batch { commands: cmds })
}

/// Plays a strip backward over the same frames it shows now: it starts on
/// what used to be its last frame and ends on what used to be its first.
pub fn reverse(p: &Project, strip: &str) -> EditResult {
    let Placed { strip, time, .. } = placed(p, strip)?;
    if strip.params.get("speed").is_some_and(Param::varies) {
        return Err(format!("strip {} has a keyframed speed; reverse works on a constant speed", strip.id));
    }
    let last = strip.strip_source_frame(time.end - 1);
    set_speed(p, &strip.id, -strip.strip_speed(time.start), Some(last))
}

/// A freeze frame from `frame` on: the strip is split there and the second
/// part holds the source frame that was showing at `frame`.
pub fn freeze(p: &Project, strip: &str, frame: i64) -> EditResult {
    let Placed { strip, time, .. } = placed(p, strip)?;
    let held = strip.strip_source_frame(frame);
    if frame == time.start {
        return set_speed(p, &strip.id, 0.0, Some(held));
    }
    let Command::Batch { commands: mut cmds } = split(p, &strip.id, frame)? else { unreachable!() };
    let right = match &cmds[0] {
        Command::AddNode { id: Some(id), .. } => id.clone(),
        _ => unreachable!("split adds the second part first"),
    };
    cmds.push(Command::SetParam { node: right.clone(), param: "speed".into(), value: Param::Static(Value::Number(0.0)) });
    cmds.push(Command::SetTimeRange { node: right, time: Some(TimeRange { start: frame, end: time.end, offset: frame - held }) });
    Ok(Command::Batch { commands: cmds })
}
