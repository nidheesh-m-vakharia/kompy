//! Audio clips on the shared timeline: voice, music and effects. A clip
//! starts at a frame, or at an offset from a named marker so it moves when
//! the marker moves.

use serde::{Deserialize, Serialize};

use crate::model::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioRole {
    #[default]
    Voice,
    Music,
    Sfx,
}

impl AudioRole {
    pub fn name(self) -> &'static str {
        match self {
            AudioRole::Voice => "voice",
            AudioRole::Music => "music",
            AudioRole::Sfx => "sfx",
        }
    }
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Audio or video file, relative to the project folder.
    pub file: String,
    #[serde(default)]
    pub role: AudioRole,
    /// Project frame where the clip's first sample (after `source_in`)
    /// plays; relative to `marker` when one is set.
    #[serde(default)]
    pub start: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// Trim: seconds into the file where playback begins.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub source_in: f64,
    /// Trim: seconds into the file where playback ends (None = file end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_out: Option<f64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
}

impl AudioClip {
    /// Project frame the clip starts at, resolving its marker.
    pub fn start_frame(&self, project: &Project) -> Option<i64> {
        match &self.marker {
            Some(m) => project.marker_frame(m).map(|f| f + self.start),
            None => Some(self.start),
        }
    }

    /// Start in seconds on the project clock.
    pub fn start_seconds(&self, project: &Project) -> Option<f64> {
        self.start_frame(project).map(|f| project.settings.seconds(f as f64))
    }

    /// Checks fields, returning what is wrong and what is valid.
    pub fn validate(&self, project: &Project) -> Result<(), String> {
        let who = if self.name.is_empty() { self.id.clone() } else { self.name.clone() };
        if self.file.trim().is_empty() {
            return Err(format!("audio clip {who}: file is empty; give a path relative to the project folder"));
        }
        if !self.gain_db.is_finite() || !(-60.0..=24.0).contains(&self.gain_db) {
            return Err(format!("audio clip {who}: gain_db {} is out of range; use -60 to 24 dB", self.gain_db));
        }
        for (name, v) in [("fade_in", self.fade_in), ("fade_out", self.fade_out), ("source_in", self.source_in)] {
            if !v.is_finite() || v < 0.0 {
                return Err(format!("audio clip {who}: {name} {v} must be a number of seconds >= 0"));
            }
        }
        if let Some(out) = self.source_out
            && (!out.is_finite() || out <= self.source_in)
        {
            return Err(format!("audio clip {who}: source_out ({out}) must be after source_in ({})", self.source_in));
        }
        if let Some(m) = &self.marker
            && project.marker_frame(m).is_none()
        {
            let names: Vec<&str> = project.markers.keys().map(String::as_str).collect();
            return Err(format!(
                "audio clip {who}: no marker named {m:?}; markers: {}",
                if names.is_empty() { "(none)".into() } else { names.join(", ") }
            ));
        }
        Ok(())
    }
}

/// Fields of a clip to change; `None` leaves a field as it is. For `marker`,
/// `Some(None)` detaches the clip (its start becomes absolute).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub role: Option<AudioRole>,
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default, with = "double_option", skip_serializing_if = "Option::is_none")]
    pub marker: Option<Option<String>>,
    #[serde(default)]
    pub source_in: Option<f64>,
    #[serde(default, with = "double_option", skip_serializing_if = "Option::is_none")]
    pub source_out: Option<Option<f64>>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub fade_in: Option<f64>,
    #[serde(default)]
    pub fade_out: Option<f64>,
    #[serde(default)]
    pub muted: Option<bool>,
}

impl AudioPatch {
    pub fn apply(&self, c: &mut AudioClip) {
        if let Some(v) = &self.name {
            c.name = v.clone();
        }
        if let Some(v) = &self.file {
            c.file = v.clone();
        }
        if let Some(v) = self.role {
            c.role = v;
        }
        if let Some(v) = self.start {
            c.start = v;
        }
        if let Some(v) = &self.marker {
            c.marker = v.clone();
        }
        if let Some(v) = self.source_in {
            c.source_in = v;
        }
        if let Some(v) = self.source_out {
            c.source_out = v;
        }
        if let Some(v) = self.gain_db {
            c.gain_db = v;
        }
        if let Some(v) = self.fade_in {
            c.fade_in = v;
        }
        if let Some(v) = self.fade_out {
            c.fade_out = v;
        }
        if let Some(v) = self.muted {
            c.muted = v;
        }
    }
}

/// `null` means "set to none"; a missing field means "unchanged".
mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(v: &Option<Option<T>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(inner) => inner.serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}
