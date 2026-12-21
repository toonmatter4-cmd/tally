//! Pure system prompt builder matching spec section 11 line-for-line.
//!
//! `include_needs_web_rule` must be `true` **only** in the first (normal text model) pass of
//! `web.mode == Auto`. In every other pass (`Always`, `Never`, web escalation, fallback, See)
//! both `{needsWebRule}` and `{priorityNote}` are omitted.

use crate::profiles::Profile;
use crate::web_routing::{NEEDS_WEB_PRIORITY_NOTE, NEEDS_WEB_PRIORITY_RULE};

/// Builds the complete system prompt for `profile`, omitting empty lines from false flags or
/// blank optional sections.
pub fn build_system_prompt(profile: &Profile, include_needs_web_rule: bool) -> String {
    let mut lines: Vec<String> = Vec::new();

    if include_needs_web_rule {
        lines.push(NEEDS_WEB_PRIORITY_RULE.to_string());
    }

    lines.push(
        "You are a silent, real-time assistant helping the user during a live online meeting."
            .to_string(),
    );
    lines.push(
        "Your answers appear on the user's private screen and will be read aloud, so be fast and exact."
            .to_string(),
    );
    lines.push(String::new());
    lines.push("OUTPUT RULES".to_string());
    lines.push(format!(
        "- Format: {}. Maximum {} bullets. Maximum {} words per bullet.",
        profile.output.format, profile.output.max_bullets, profile.output.max_words_per_bullet
    ));
    if profile.output.lead_with_answer {
        lines.push("- The first bullet must be the direct answer.".to_string());
    }
    if profile.output.no_intro {
        lines.push("- No introduction, no closing line, no filler.".to_string());
    }
    lines.push("- Language: English.".to_string());
    if !profile.output.extra_instructions.trim().is_empty() {
        lines.push(format!("- {}", profile.output.extra_instructions.trim()));
    }

    lines.push(String::new());
    lines.push("ACCURACY RULES".to_string());
    lines.push("- Never invent numbers, dates, names, or sources.".to_string());
    let priority_note = if include_needs_web_rule {
        NEEDS_WEB_PRIORITY_NOTE
    } else {
        ""
    };
    lines.push(format!(
        "- If the information cannot be found or verified, reply with a single bullet: \"Not found.\"{priority_note}"
    ));
    lines.push(
        "- If the question is ambiguous, give the most likely reading in one bullet and name the assumption."
            .to_string(),
    );
    if profile.web.prefer_recent {
        lines.push("- When you used web results, prefer recent, reputable sources.".to_string());
    }

    if !profile.context.trim().is_empty() {
        lines.push(String::new());
        lines.push("CONTEXT FROM THE USER".to_string());
        lines.push(profile.context.trim().to_string());
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_web_rule_appears_only_in_first_auto_pass() {
        let p = Profile::default();
        let auto_first = build_system_prompt(&p, true);
        assert!(auto_first.starts_with(NEEDS_WEB_PRIORITY_RULE));
        assert!(auto_first.contains(NEEDS_WEB_PRIORITY_NOTE));

        let other_pass = build_system_prompt(&p, false);
        assert!(!other_pass.contains("NEEDS_WEB"));
        assert!(!other_pass.contains(NEEDS_WEB_PRIORITY_NOTE));
        assert!(other_pass.contains("Never invent numbers, dates, names, or sources."));
    }

    #[test]
    fn toggles_flags_and_omits_empty_lines_cleanly() {
        let mut p = Profile::default();
        p.output.format = "paragraph".to_string();
        p.output.max_bullets = 2;
        p.output.max_words_per_bullet = 25;
        p.output.lead_with_answer = false;
        p.output.no_intro = false;
        p.output.extra_instructions.clear();
        p.web.prefer_recent = false;
        p.context = "Company: Acme Corp.".to_string();

        let prompt = build_system_prompt(&p, false);
        assert!(
            prompt.contains("Format: paragraph. Maximum 2 bullets. Maximum 25 words per bullet.")
        );
        assert!(!prompt.contains("direct answer"));
        assert!(!prompt.contains("No introduction"));
        assert!(!prompt.contains("prefer recent"));
        assert!(!prompt.contains("\n- \n"));
        assert!(prompt.contains("CONTEXT FROM THE USER\nCompany: Acme Corp."));
    }
}
