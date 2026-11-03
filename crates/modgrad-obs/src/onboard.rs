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
/// A Claude Code skill for using the MCP tools well (`/skills/mcp.md`).
pub const MCP_SKILL_MD: &str = include_str!("onboard/mcp_skill.md");
/// `python -u train.py 2>&1 | python3 modgrad_pipe.py <run>`: tees stdout,
/// posts lines to `.../text` in batches, finishes the run at EOF.
pub const PIPE_PY: &str = include_str!("onboard/pipe.py");

/// Step 1 of [`QUICKSTART`] on a server without anonymous projects.
const STEP1_SIGNED_IN: &str = "1. Token. Anonymous projects are off on this server, so ask the user for a
   project token. They sign in at {base}/login, then on {base}/account make a
   project and an API token for it (shown once). Then:
     export MODGRAD_URL={base} MODGRAD_TOKEN=obsp_...
   A run id without \"/\" lands in the token's project: run \"exp1\" is stored as
   \"<project>/exp1\". Below, read <project> where it says anon-myproj-<hex>.
";

/// `template` with every `{base}` replaced by `base` (no trailing `/`).
/// Every `{base}` in a template is the placeholder, so code in them must
/// not name a variable `base` inside an f-string.
pub fn render(template: &str, base: &str) -> String {
    template.replace("{base}", base.trim_end_matches('/'))
}

/// The quickstart for a server at `base`; `anon` = it issues anonymous
/// projects (`POST /api/v1/projects`), else step 1 asks for a token.
pub fn quickstart(base: &str, anon: bool) -> String {
    let mut q = QUICKSTART.to_string();
    if !anon && let (Some(a), Some(b)) = (q.find("1. Token."), q.find("2. Send metrics.")) {
        q.replace_range(a..b, &format!("{STEP1_SIGNED_IN}\n"));
    }
    render(&q, base)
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
        let off = quickstart("https://o.example", false);
        assert!(off.contains("Anonymous projects are off") && !off.contains("POST https://o.example/api/v1/projects") && off.contains("\n\n2. Send metrics."), "{off}");
        assert_eq!(quickstart("https://o.example", true), render(QUICKSTART, "https://o.example"));
        assert_eq!(PIPE_PY.matches("{base}").count(), 2, "pipe.py: only the docstring and the URL default");
        assert!(SKILL_MD.starts_with("---\nname: modgrad\ndescription: "));
    }
}
