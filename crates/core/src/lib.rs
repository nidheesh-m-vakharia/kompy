//! Kompy's document model: graph, timeline, keyframes, commands and undo.
//! No UI or GPU code lives here.

pub mod anim;
pub mod audio;
pub mod command;
pub mod file;
pub mod model;
pub mod policy;
pub mod session;
pub mod spec;
pub mod value;

pub use anim::{Interp, Keyframe, Param};
pub use audio::{AudioClip, AudioPatch, AudioRole};
pub use command::{Command, CommandError};
pub use model::{Link, Marker, MotionBlur, Node, NodeId, Precision, Project, Settings, Tempo, TimeRange, new_id};
pub use session::{Actor, Event, EventKind, Session, SharedSession};
pub use spec::{Catalog, NodeKindSpec, ParamSpec, ParamType, PortSpec, PortType};
pub use value::{BezierPath, PathPoint, Rational, Value};
