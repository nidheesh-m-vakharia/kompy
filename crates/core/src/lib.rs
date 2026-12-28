//! Kompy's document model: graph, timeline, keyframes, commands and undo.
//! No UI or GPU code lives here.

pub mod anim;
pub mod audio;
pub mod color;
pub mod command;
pub mod edit;
pub mod file;
pub mod model;
pub mod otio;
pub mod policy;
pub mod session;
pub mod spec;
pub mod value;
pub mod versions;

pub use anim::{Interp, Keyframe, Param};
pub use audio::{AudioClip, AudioPatch, AudioRole};
pub use command::{COMMAND_OPS, Command, CommandError};
pub use model::{Comment, Layout, Link, Marker, MotionBlur, Node, NodeId, Precision, Project, Reply, Settings, StyleRules, Tempo, TimeRange, new_id};
pub use session::{Actor, Event, EventKind, Session, SharedSession};
pub use spec::{Catalog, NodeKindSpec, ParamSpec, ParamType, PortSpec, PortType};
pub use value::{BezierPath, PathPoint, Rational, Value};
