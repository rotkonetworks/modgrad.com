//! Onboarding texts for a person or coding agent that has only a server
//! URL: the quickstart (`/llms.txt`), a Claude Code skill (`/skill.md`,
//! also written by `modgrad init --mcp claude`) and a stdlib-Python pipe
//! (`/pipe.py`). Each holds `{base}` where the server URL goes; [`render`]
//! fills it in. The server and the CLI share these bytes so they cannot drift.

/// One screen: get a token, the three ways to send metrics, finish, verify,
/// where the CLI comes from.
pub const QUICKSTART: &str = include_str!("onboard/quickstart.txt");
/// A Claude Code `SKILL.md`: add modgrad logging to any repo.
pub const SKILL_MD: &str = include_str!("onboard/skill.md");
/// `python -u train.py 2>&1 | python3 modgrad_pipe.py <run>`: tees stdout,
/// posts lines to `.../text` in batches, finishes the run at EOF.
pub const PIPE_PY: &str = include_str!("onboard/pipe.py");

/// `template` with every `{base}` replaced by `base` (no trailing `/`).
pub fn render(template: &str, base: &str) -> String {
    template.replace("{base}", base.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_placeholder_is_filled() {
        for t in [QUICKSTART, SKILL_MD, PIPE_PY] {
            let r = render(t, "https://obs.example.org/");
            assert!(!r.contains("{base}"));
            assert!(r.contains("https://obs.example.org"));
            assert!(!r.contains("https://obs.example.org/api//"));
        }
        assert!(QUICKSTART.lines().count() <= 45, "the quickstart is one screen");
        assert!(SKILL_MD.starts_with("---\nname: modgrad\ndescription: "));
    }
}
