//! Instruction profile schema, defaults, and sanitization (spec section 11).
//!
//! Security/privacy rule: never log `context` or `extra_instructions`.

use crate::web_routing::WebMode;
use serde::{Deserialize, Serialize};

pub const MIN_BULLETS: u32 = 1;
pub const MAX_BULLETS: u32 = 10;
pub const MIN_WORDS_PER_BULLET: u32 = 5;
pub const MAX_WORDS_PER_BULLET: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputRules {
    pub format: String,
    pub max_bullets: u32,
    pub max_words_per_bullet: u32,
    pub lead_with_answer: bool,
    pub no_intro: bool,
    pub extra_instructions: String,
}

impl Default for OutputRules {
    fn default() -> Self {
        Self {
            format: "bullets".to_string(),
            max_bullets: 4,
            max_words_per_bullet: 18,
            lead_with_answer: true,
            no_intro: true,
            extra_instructions: "Put any number or date first in its bullet.".to_string(),
        }
    }
}

impl OutputRules {
    pub fn sanitize(&mut self) {
        let fmt = self.format.trim().to_ascii_lowercase();
        self.format = if fmt == "paragraph" {
            "paragraph".to_string()
        } else {
            "bullets".to_string()
        };
        self.max_bullets = self.max_bullets.clamp(MIN_BULLETS, MAX_BULLETS);
        self.max_words_per_bullet = self
            .max_words_per_bullet
            .clamp(MIN_WORDS_PER_BULLET, MAX_WORDS_PER_BULLET);
        self.extra_instructions = self.extra_instructions.trim().to_string();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebRules {
    pub mode: WebMode,
    pub prefer_recent: bool,
    pub show_sources: bool,
}

impl Default for WebRules {
    fn default() -> Self {
        Self {
            mode: WebMode::Auto,
            prefer_recent: true,
            show_sources: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeeRules {
    /// Kept in schema for future compatibility; hidden in UI while unbuilt.
    pub web_follow_up: bool,
    pub prefer_screen_over_web: bool,
}

impl Default for SeeRules {
    fn default() -> Self {
        Self {
            web_follow_up: false,
            prefer_screen_over_web: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub name: String,
    pub output: OutputRules,
    pub web: WebRules,
    pub see: SeeRules,
    pub context: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            output: OutputRules::default(),
            web: WebRules::default(),
            see: SeeRules::default(),
            context: String::new(),
        }
    }
}

impl Profile {
    pub fn sanitize(&mut self) {
        let name = self.name.trim();
        self.name = if name.is_empty() {
            "Unnamed".to_string()
        } else {
            name.chars().take(48).collect()
        };
        self.output.sanitize();
        self.context = self.context.trim().to_string();
    }
}

/// Built-in starter profiles (`Default`, `Sales demo`, `Client review`).
pub fn default_profiles() -> Vec<Profile> {
    vec![
        Profile::default(),
        Profile {
            name: "Sales demo".to_string(),
            output: OutputRules {
                format: "bullets".to_string(),
                max_bullets: 3,
                max_words_per_bullet: 15,
                lead_with_answer: true,
                no_intro: true,
                extra_instructions: "Highlight business value and concrete numbers first."
                    .to_string(),
            },
            web: WebRules::default(),
            see: SeeRules::default(),
            context: String::new(),
        },
        Profile {
            name: "Client review".to_string(),
            output: OutputRules {
                format: "paragraph".to_string(),
                max_bullets: 2,
                max_words_per_bullet: 25,
                lead_with_answer: true,
                no_intro: true,
                extra_instructions: "Keep tone calm, concise, and factual.".to_string(),
            },
            web: WebRules {
                mode: WebMode::Auto,
                prefer_recent: true,
                show_sources: true,
            },
            see: SeeRules::default(),
            context: String::new(),
        },
    ]
}

/// Ensures at least one profile exists, names are non-empty and unique, and `active` points to
/// an existing profile.
pub fn sanitize_profiles(profiles: &mut Vec<Profile>, active: &mut String) {
    if profiles.is_empty() {
        *profiles = default_profiles();
    }
    let mut seen: Vec<String> = Vec::new();
    for p in profiles.iter_mut() {
        p.sanitize();
        let base = p.name.clone();
        let mut candidate = base.clone();
        let mut n = 2usize;
        while seen.iter().any(|s| s.eq_ignore_ascii_case(&candidate)) {
            candidate = format!("{base} {n}");
            n += 1;
        }
        p.name = candidate.clone();
        seen.push(candidate);
    }
    let trimmed_active = active.trim();
    if !profiles
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(trimmed_active))
    {
        *active = profiles[0].name.clone();
    } else {
        *active = profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(trimmed_active))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| profiles[0].name.clone());
    }
}

pub fn active_profile(profiles: &[Profile], active_name: &str) -> Profile {
    profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(active_name.trim()))
        .or_else(|| profiles.first())
        .cloned()
        .unwrap_or_default()
}
