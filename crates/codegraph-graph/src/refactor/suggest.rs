// ABOUTME: Community-driven refactoring suggestions, ported from code-review-graph.
// ABOUTME: Produces remove suggestions from dead code and move suggestions across communities.

use rusqlite::{Connection, Result};
use serde::Serialize;
use std::path::Path;

use super::dead_code::find_dead_code;
use crate::analysis::sanitize_name;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    pub symbols: Vec<String>,
    pub rationale: String,
}

pub fn suggest_refactorings(conn: &Connection, root: &Path) -> Result<Vec<Suggestion>> {
    let mut suggestions = Vec::new();

    let dead = find_dead_code(conn, root, None, None)?;
    for d in dead {
        suggestions.push(Suggestion {
            kind: "remove".to_string(),
            description: format!("Remove unused {} '{}'", d.kind.to_lowercase(), d.name),
            symbols: vec![d.qualified_name],
            rationale:
                "No callers, no test references, no importers, not an entry point.".to_string(),
        });
    }

    let mut stmt = conn.prepare("SELECT id, name FROM communities")?;
    let community_rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    if !community_rows.is_empty() {
        let mut node_community: std::collections::HashMap<String, i64> =
            std::collections::HashMap::new();
        let mut community_names: std::collections::HashMap<i64, String> =
            std::collections::HashMap::new();
        for (cid, cname) in &community_rows {
            community_names.insert(*cid, cname.clone());
            let mut mstmt =
                conn.prepare("SELECT qualified_name FROM nodes WHERE community_id = ?1")?;
            let qns = mstmt
                .query_map([cid], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for qn in qns {
                node_community.insert(qn, *cid);
            }
        }

        let mut fstmt = conn.prepare("SELECT * FROM nodes WHERE kind IN ('Function')")?;
        // We only need qualified_name, name, extra.verilog_kind, community mapping
        // Use column names by position from nodes schema: id,kind,name,qualified_name,...
        let func_rows = fstmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>("qualified_name")?,
                    r.get::<_, String>("name")?,
                    r.get::<_, Option<String>>("extra")?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        for (fqn, fname, extra_raw) in func_rows {
            let extra = extra_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            if extra.get("verilog_kind").and_then(|v| v.as_str()).is_some() {
                continue;
            }
            let Some(&f_community) = node_community.get(&fqn) else {
                continue;
            };
            let mut estmt = conn.prepare(
                "SELECT * FROM edges WHERE target_qualified = ?1 ORDER BY id",
            )?;
            let incoming_calls = estmt
                .query_map([fqn.as_str()], |r| {
                    Ok((
                        r.get::<_, String>("kind")?,
                        r.get::<_, String>("source_qualified")?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let incoming_calls: Vec<String> = incoming_calls
                .into_iter()
                .filter(|(k, _)| k == "CALLS")
                .map(|(_, s)| s)
                .collect();
            if incoming_calls.is_empty() {
                continue;
            }
            let mut caller_communities = std::collections::HashSet::new();
            for src in &incoming_calls {
                if let Some(&c) = node_community.get(src) {
                    caller_communities.insert(c);
                }
            }
            if caller_communities.len() == 1 {
                let target_community = *caller_communities.iter().next().unwrap();
                if target_community != f_community {
                    let src_name = community_names
                        .get(&f_community)
                        .cloned()
                        .unwrap_or_else(|| format!("community-{f_community}"));
                    let tgt_name = community_names
                        .get(&target_community)
                        .cloned()
                        .unwrap_or_else(|| format!("community-{target_community}"));
                    suggestions.push(Suggestion {
                        kind: "move".to_string(),
                        description: format!(
                            "Move '{}' from '{}' to '{}'",
                            sanitize_name(&fname),
                            src_name,
                            tgt_name
                        ),
                        symbols: vec![sanitize_name(&fqn)],
                        rationale: format!(
                            "Function is in community '{src_name}' but only called by members of community '{tgt_name}'."
                        ),
                    });
                }
            }
        }
    }

    Ok(suggestions)
}
