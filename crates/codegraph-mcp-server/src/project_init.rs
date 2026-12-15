// ABOUTME: Project initialization chooses local hooks and merges agent instructions before indexing.
// ABOUTME: Setup is provider-independent, preserves unrelated content, and is repeatable.

use crate::agent_hooks::{self, Harness};
use crate::{mcp_config, opencode_config, skills, uninstall};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use std::{
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
};

pub const PROJECT_INSTRUCTIONS: &str = include_str!("prompts/project_instructions.md");
const BEGIN: &str = "<!-- codegraph:begin -->";
const END: &str = "<!-- codegraph:end -->";

/// Legacy `--hooks` values, kept as an alias of `--agent` (`both` = claude + codex).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HookSelection {
    Claude,
    Codex,
    Both,
    None,
}

/// One `--agent` value; several may be given (`--agent claude,opencode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
    Opencode,
    All,
    None,
}

/// The agents a project is set up for: Claude Code and Codex get hooks, OpenCode gets its MCP
/// entry, and all of them share the `AGENTS.md`/`CLAUDE.md` instruction blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentSelection {
    pub claude: bool,
    pub codex: bool,
    pub opencode: bool,
}

impl AgentSelection {
    pub const ALL: Self = Self {
        claude: true,
        codex: true,
        opencode: true,
    };

    pub fn from_agents(agents: &[Agent]) -> Self {
        agents
            .iter()
            .fold(Self::default(), |selection, agent| match agent {
                Agent::Claude => Self {
                    claude: true,
                    ..selection
                },
                Agent::Codex => Self {
                    codex: true,
                    ..selection
                },
                Agent::Opencode => Self {
                    opencode: true,
                    ..selection
                },
                Agent::All => Self::ALL,
                Agent::None => selection,
            })
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    pub(crate) fn includes_claude(self) -> bool {
        self.claude
    }

    pub(crate) fn includes_codex(self) -> bool {
        self.codex
    }

    pub(crate) fn includes_opencode(self) -> bool {
        self.opencode
    }

    fn harness(self) -> Option<Harness> {
        match (self.claude, self.codex) {
            (true, true) => Some(Harness::Both),
            (true, false) => Some(Harness::Claude),
            (false, true) => Some(Harness::Codex),
            (false, false) => None,
        }
    }

    fn names(self) -> String {
        let names: Vec<_> = [
            (self.claude, "claude"),
            (self.codex, "codex"),
            (self.opencode, "opencode"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    }
}

impl From<HookSelection> for AgentSelection {
    fn from(hooks: HookSelection) -> Self {
        Self {
            claude: matches!(hooks, HookSelection::Claude | HookSelection::Both),
            codex: matches!(hooks, HookSelection::Codex | HookSelection::Both),
            opencode: false,
        }
    }
}

struct GuidanceChange {
    path: PathBuf,
    contents: String,
    changed: bool,
}

/// Finish all project-local setup before the caller loads providers or starts indexing.
pub fn prepare(project: &Path, requested: Option<AgentSelection>, mcp: bool) -> Result<PathBuf> {
    let project = agent_hooks::project_directory(project)?;
    eprintln!("Step 1: Project-local agent setup (Claude Code/Codex hooks, OpenCode MCP entry)");
    let selection = if let Some(selection) = requested {
        selection
    } else if [Harness::Claude, Harness::Codex]
        .into_iter()
        .any(|harness| {
            agent_hooks::install(&project, harness, true)
                .is_ok_and(|changes| changes.iter().all(|change| !change.changed))
        })
        || opencode_config::configured(&project).is_ok_and(|path| path.is_some())
    {
        eprintln!("Existing CodeGraph setup found; use --agent to add another agent.");
        AgentSelection::default()
    } else {
        if !io::stdin().is_terminal() {
            bail!(
                "Select agents with --agent claude|codex|opencode|all|none, or run init in an interactive terminal. No files were changed."
            );
        }
        prompt_selection(&mut io::stdin().lock(), &mut io::stderr().lock())?
    };
    eprintln!("Agents: {}", selection.names());

    if mcp && selection.is_empty() {
        bail!(
            "--mcp needs an agent: pass --agent claude|codex|opencode|all (or --hooks claude|codex|both). No files were changed."
        );
    }
    // Validate every selected setting and both instruction files before any writes.
    let hooks = selection
        .harness()
        .map(|harness| agent_hooks::install(&project, harness, true))
        .transpose()?
        .unwrap_or_default();
    let guidance = guidance_changes(&project)?;
    let skills = if selection.includes_claude() {
        skills::plan_install(&project)?
    } else {
        Vec::new()
    };
    let mut mcp_edits = if mcp {
        mcp_config::plan_install(&project, selection)?
    } else {
        Vec::new()
    };
    // OpenCode has no CodeGraph hooks, so its MCP entry is always written.
    if selection.includes_opencode() {
        mcp_edits.extend(opencode_config::plan_install(&project)?);
    }
    agent_hooks::apply_changes(&hooks)?;
    for change in &hooks {
        eprintln!(
            "{} {}",
            if change.changed {
                "Updated"
            } else {
                "Already configured:"
            },
            change.path.display()
        );
    }
    eprintln!("Step 2: Project agent instructions");
    for change in guidance {
        if change.changed {
            agent_hooks::write_project_file(&change.path, change.contents.as_bytes())?;
        }
        eprintln!(
            "{} {}",
            if change.changed {
                "Updated"
            } else {
                "Already configured:"
            },
            change.path.display()
        );
    }
    if !skills.is_empty() {
        eprintln!("Step 3: Claude Code review skills");
        for (path, edit) in &skills {
            uninstall::apply(path, edit)?;
            eprintln!("Updated {}", path.display());
        }
    }
    if !mcp_edits.is_empty() {
        eprintln!("Step 4: MCP server registration");
        for (path, edit) in &mcp_edits {
            uninstall::apply(path, edit)?;
            eprintln!("Updated {}", path.display());
        }
    }
    if mcp && selection.includes_codex() {
        eprintln!("Note: Codex reads project .codex/config.toml only for trusted projects.");
    }
    Ok(project)
}

fn prompt_selection(input: &mut impl BufRead, output: &mut impl Write) -> Result<AgentSelection> {
    writeln!(
        output,
        "Set up CodeGraph for these agents, in this project only:"
    )?;
    writeln!(
        output,
        "  1) Claude Code   2) Codex   3) OpenCode   4) All   5) None"
    )?;
    loop {
        write!(output, "Choice (several allowed, e.g. 1,3) [5]: ")?;
        output.flush()?;
        let mut choice = String::new();
        if input.read_line(&mut choice)? == 0 {
            bail!("Agent selection cancelled; pass --agent claude|codex|opencode|all|none.");
        }
        let agents: Option<Vec<Agent>> = choice
            .split([',', ' '])
            .map(|token| token.trim().to_ascii_lowercase())
            .filter(|token| !token.is_empty())
            .map(|token| match token.as_str() {
                "1" | "claude" => Some(vec![Agent::Claude]),
                "2" | "codex" => Some(vec![Agent::Codex]),
                "3" | "opencode" => Some(vec![Agent::Opencode]),
                "4" | "all" => Some(vec![Agent::All]),
                "both" => Some(vec![Agent::Claude, Agent::Codex]),
                "5" | "none" => Some(vec![Agent::None]),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(|groups| groups.concat());
        match agents {
            Some(agents) => return Ok(AgentSelection::from_agents(&agents)),
            None => writeln!(
                output,
                "Enter numbers 1-5 or names (claude, codex, opencode, all, none), comma-separated."
            )?,
        }
    }
}

fn guidance_changes(project: &Path) -> Result<Vec<GuidanceChange>> {
    ["AGENTS.md", "CLAUDE.md"]
        .into_iter()
        .map(|name| {
            let path = project.join(name);
            agent_hooks::reject_symlink(&path)?;
            let original = match fs::read_to_string(&path) {
                Ok(contents) => contents,
                Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
                Err(error) => {
                    return Err(error).with_context(|| format!("Cannot read {}", path.display()));
                }
            };
            let contents = merge_guidance(&original)
                .with_context(|| format!("Cannot update {}", path.display()))?;
            Ok(GuidanceChange {
                path,
                changed: original != contents,
                contents,
            })
        })
        .collect()
}

/// Inspect real Markdown lines, ignoring headings and ownership markers inside fences.
fn visible_lines(contents: &str) -> Result<Vec<(usize, usize, &str)>> {
    let mut lines = Vec::new();
    let mut offset = 0;
    let mut fence: Option<(char, usize)> = None;
    for line in contents.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        let trimmed = text.trim_start();
        let first = trimmed.chars().next().unwrap_or(' ');
        let width = trimmed.chars().take_while(|ch| *ch == first).count();
        let indent = text.len() - trimmed.len();
        if let Some((character, length)) = fence {
            if indent <= 3
                && first == character
                && width >= length
                && trimmed[width..].trim().is_empty()
            {
                fence = None;
            }
        } else if indent <= 3 && matches!(first, '`' | '~') && width >= 3 {
            fence = Some((first, width));
        } else {
            lines.push((offset, offset + line.len(), text));
        }
        offset += line.len();
    }
    if fence.is_some() {
        bail!(
            "An unclosed Markdown code fence would hide the CodeGraph instructions; close it before retrying."
        );
    }
    Ok(lines)
}

fn managed_block(include_heading: bool, newline: &str) -> String {
    let instructions = if include_heading {
        PROJECT_INSTRUCTIONS
    } else {
        PROJECT_INSTRUCTIONS.strip_prefix("# codegraph\n").unwrap()
    };
    format!("{BEGIN}\n{instructions}{END}\n").replace('\n', newline)
}

/// Inverse of [`merge_guidance`]: removes the marked block and nothing else. A block at the end
/// of the file also drops the blank lines `merge_guidance` put before it.
pub(crate) fn strip_guidance(original: &str) -> Result<String> {
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines = visible_lines(original)?;
    let begins: Vec<_> = lines.iter().filter(|(_, _, text)| *text == BEGIN).collect();
    let ends: Vec<_> = lines.iter().filter(|(_, _, text)| *text == END).collect();
    match (begins.as_slice(), ends.as_slice()) {
        ([begin], [end]) if begin.0 < end.0 => {
            let (head, tail) = (&original[..begin.0], &original[end.1..]);
            if tail.trim().is_empty() {
                let head = head.trim_end();
                Ok(if head.is_empty() {
                    String::new()
                } else {
                    format!("{head}{newline}")
                })
            } else {
                Ok(format!("{head}{tail}"))
            }
        }
        ([], []) => Ok(original.to_string()),
        _ => bail!(
            "CodeGraph instruction markers are duplicated, reversed or incomplete; repair the managed block before retrying."
        ),
    }
}

fn merge_guidance(original: &str) -> Result<String> {
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines = visible_lines(original)?;
    let begins: Vec<_> = lines.iter().filter(|(_, _, text)| *text == BEGIN).collect();
    let ends: Vec<_> = lines.iter().filter(|(_, _, text)| *text == END).collect();
    match (begins.as_slice(), ends.as_slice()) {
        ([begin], [end]) if begin.0 < end.0 => {
            let include_heading = !lines.iter().any(|(offset, _, text)| {
                text.eq_ignore_ascii_case("# codegraph") && (*offset < begin.0 || *offset > end.0)
            });
            Ok(format!(
                "{}{}{}",
                &original[..begin.0],
                managed_block(include_heading, newline),
                &original[end.1..]
            ))
        }
        ([], []) => {
            if let Some((_, end, _)) = lines
                .iter()
                .find(|(_, _, text)| text.eq_ignore_ascii_case("# codegraph"))
            {
                let separator = if original[..*end].ends_with('\n') {
                    ""
                } else {
                    newline
                };
                Ok(format!(
                    "{}{separator}{}{}",
                    &original[..*end],
                    managed_block(false, newline),
                    &original[*end..]
                ))
            } else {
                let separator =
                    if original.is_empty() || original.ends_with(&format!("{newline}{newline}")) {
                        ""
                    } else if original.ends_with(newline) {
                        newline
                    } else if newline == "\r\n" {
                        "\r\n\r\n"
                    } else {
                        "\n\n"
                    };
                Ok(format!(
                    "{original}{separator}{}",
                    managed_block(true, newline)
                ))
            }
        }
        _ => bail!(
            "CodeGraph instruction markers are duplicated, reversed or incomplete; repair the managed block before retrying."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_offers_all_choices_and_retries_invalid_input() {
        let only = |claude, codex, opencode| AgentSelection {
            claude,
            codex,
            opencode,
        };
        for (input, expected) in [
            ("1\n", only(true, false, false)),
            ("2\n", only(false, true, false)),
            ("3\n", only(false, false, true)),
            ("4\n", AgentSelection::ALL),
            ("5\n", AgentSelection::default()),
            ("\n", AgentSelection::default()),
            ("1,3\n", only(true, false, true)),
            ("wrong\nboth\n", only(true, true, false)),
            ("opencode codex\n", only(false, true, true)),
        ] {
            let mut output = Vec::new();
            let actual = prompt_selection(&mut io::Cursor::new(input), &mut output).unwrap();
            assert_eq!(actual, expected, "{input:?}");
            let output = String::from_utf8(output).unwrap();
            for label in ["Claude Code", "Codex", "OpenCode", "All", "None"] {
                assert!(output.contains(label));
            }
        }
        assert!(prompt_selection(&mut io::Cursor::new(""), &mut Vec::new()).is_err());
    }

    #[test]
    fn agent_values_and_the_legacy_hooks_alias_map_to_the_same_selection() {
        assert_eq!(
            AgentSelection::from_agents(&[Agent::All]),
            AgentSelection::ALL
        );
        assert!(AgentSelection::from_agents(&[Agent::None]).is_empty());
        assert_eq!(
            AgentSelection::from(HookSelection::Both),
            AgentSelection::from_agents(&[Agent::Claude, Agent::Codex])
        );
        assert_eq!(
            AgentSelection::from(HookSelection::None),
            AgentSelection::default()
        );
        assert!(matches!(AgentSelection::ALL.harness(), Some(Harness::Both)));
        assert!(
            AgentSelection::from_agents(&[Agent::Opencode])
                .harness()
                .is_none()
        );
    }

    #[test]
    fn guidance_preserves_custom_sections_and_is_idempotent() {
        let original = "# Team rules\nKeep these rules.\n\n# codegraph\nCustom graph policy.\n\n# More rules\nKeep these too.\n";
        let merged = merge_guidance(original).unwrap();
        assert_eq!(merged.matches("# codegraph").count(), 1);
        assert!(merged.starts_with("# Team rules\nKeep these rules.\n"));
        assert!(merged.ends_with("Custom graph policy.\n\n# More rules\nKeep these too.\n"));
        assert_eq!(merge_guidance(&merged).unwrap(), merged);
        let stale = merged.replace("start code exploration", "obsolete workflow");
        assert_eq!(merge_guidance(&stale).unwrap(), merged);
        let missing_heading = merged.replace("# codegraph\n", "");
        let repaired = merge_guidance(&missing_heading).unwrap();
        assert_eq!(repaired.matches("# codegraph").count(), 1);
        assert_eq!(merge_guidance(&repaired).unwrap(), repaired);
    }

    #[test]
    fn fenced_examples_are_ignored_and_crlf_is_preserved() {
        let original = "# Rules\r\n```md\r\n# codegraph\r\n<!-- codegraph:begin -->\r\n```\r\n";
        let merged = merge_guidance(original).unwrap();
        assert!(merged.starts_with(original));
        assert!(merged.ends_with("<!-- codegraph:end -->\r\n"));
        assert_eq!(
            visible_lines(&merged)
                .unwrap()
                .iter()
                .filter(|(_, _, text)| *text == "# codegraph")
                .count(),
            1
        );
        assert_eq!(merge_guidance(&merged).unwrap(), merged);
        assert!(merge_guidance("# Rules\n```md\n").is_err());
    }

    #[test]
    fn strip_guidance_undoes_merge_and_keeps_other_text() {
        for original in [
            "",
            "# Team rules\nKeep them.\n",
            "# Team rules\r\nKeep them.\r\n",
            "# codegraph\nmine\n\nmore\n",
        ] {
            let merged = merge_guidance(original).unwrap();
            assert_ne!(merged, original);
            assert_eq!(strip_guidance(&merged).unwrap(), original);
        }
        assert_eq!(strip_guidance("plain\n").unwrap(), "plain\n");
        assert!(strip_guidance(BEGIN).is_err());
    }

    #[test]
    fn malformed_guidance_prevents_writing_hooks_or_the_other_file() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("AGENTS.md"), "Team instructions\n").unwrap();
        fs::write(project.path().join("CLAUDE.md"), BEGIN).unwrap();
        assert!(prepare(project.path(), Some(HookSelection::Both.into()), false).is_err());
        assert!(!project.path().join(".claude").exists());
        assert!(!project.path().join(".codex").exists());
        assert_eq!(
            fs::read_to_string(project.path().join("AGENTS.md")).unwrap(),
            "Team instructions\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn guidance_symlinks_cannot_modify_another_project() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("CLAUDE.md");
        fs::write(&target, "Outside instructions\n").unwrap();
        std::os::unix::fs::symlink(&target, project.path().join("CLAUDE.md")).unwrap();
        assert!(prepare(project.path(), Some(HookSelection::Both.into()), false).is_err());
        assert_eq!(
            fs::read_to_string(target).unwrap(),
            "Outside instructions\n"
        );
        assert!(!project.path().join(".claude").exists());
        assert!(!project.path().join("AGENTS.md").exists());
    }
}
