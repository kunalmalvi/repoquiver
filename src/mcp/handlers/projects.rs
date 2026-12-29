//! Monorepo detection and the cross-project history.

use std::fmt::Write;

use super::sessions::minutes;
use crate::mcp::args::{self, Args};
use crate::mcp::runtime::detect_language;
use crate::mcp::{Runtime, ToolResult};
use crate::monorepo::{detect_monorepo_type, MonorepoDetector, INDICATORS};
use crate::project::Index;
use crate::util::quote;

/// The optional `path` argument as an existing place inside the project.
fn directory(
    runtime: &Runtime,
    args: &Args,
    invalid: &str,
) -> Result<std::path::PathBuf, ToolResult> {
    runtime
        .resolve_path(args::string(args, "path", ""), true)
        .map(|(absolute, _)| absolute)
        .map_err(|e| ToolResult::error(format!("{invalid}: {e}")))
}

pub(crate) fn detect_monorepo(runtime: &Runtime, args: &Args) -> ToolResult {
    let root = match directory(runtime, args, "Invalid path") {
        Ok(path) => path,
        Err(reply) => return reply,
    };
    let found = match MonorepoDetector::new().detect(&root) {
        Ok(found) => found,
        Err(e) => return ToolResult::error(format!("Failed to detect monorepo: {e:#}")),
    };
    ToolResult::text(match found.as_slice() {
        [] => format!("No project markers (go.mod, package.json, Cargo.toml, pyproject.toml, ...) found at: {}", root.display()),
        [only] => {
            let mut out = format!("Single project detected:\n\n- Name: {}\n- Type: {}\n- Language: {}\n- Path: {}", only.name, only.kind, only.language, only.path);
            if let Some(kind) = detect_monorepo_type(&root) {
                let _ = write!(out, "\n- Monorepo type: {kind}");
            }
            out
        }
        many => {
            let mut out = format!("Monorepo detected with {} projects:\n\n", many.len());
            for (number, project) in many.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "{}. {} ({})\n   Path: {}",
                    number + 1,
                    project.name,
                    project.language,
                    project.path
                );
                if !project.modules.is_empty() {
                    let _ = writeln!(out, "   Workspaces: {}", project.modules.len());
                }
            }
            if let Some(kind) = detect_monorepo_type(&root) {
                let _ = write!(out, "\nMonorepo type: {kind}");
            }
            out
        }
    })
}

pub(crate) fn get_project_info(runtime: &Runtime, args: &Args) -> ToolResult {
    if let Err(e) = args::require(args, &["path"]) {
        return ToolResult::error(e);
    }
    let path = match directory(runtime, args, "Invalid path") {
        Ok(path) => path,
        Err(reply) => return reply,
    };
    let Some(project) = MonorepoDetector::new().detect_project(&path, &INDICATORS) else {
        return ToolResult::text(format!("No project found at: {}", path.display()));
    };
    let mut out = format!(
        "Project: {}\nType: {}\nLanguage: {}\nPath: {}\n",
        project.name, project.kind, project.language, project.path
    );
    if !project.modules.is_empty() {
        out.push_str("\nWorkspaces:\n");
        for module in &project.modules {
            let _ = writeln!(out, "  - {module}");
        }
    }
    ToolResult::text(out)
}

fn history(runtime: &Runtime) -> Result<&Index, ToolResult> {
    runtime
        .projects
        .as_ref()
        .ok_or_else(|| ToolResult::error("project history is unavailable (see server logs)"))
}

pub(crate) fn list_projects(runtime: &Runtime, args: &Args) -> ToolResult {
    let projects = match history(runtime) {
        Ok(projects) => projects,
        Err(reply) => return reply,
    };
    let recent = projects.get_recent_projects(args::bounded(args, "limit", 10, 1, 100));
    if recent.is_empty() {
        return ToolResult::text("No projects recorded yet. Projects are recorded when they are indexed or a session is created.");
    }
    let mut out = format!("Recent projects ({}):\n\n", recent.len());
    for project in &recent {
        let _ = writeln!(
            out,
            "- {}\n  Path: {}\n  Language: {}",
            project.name, project.path, project.language
        );
        if let Some(indexed) = &project.last_indexed {
            let _ = writeln!(
                out,
                "  Last indexed: {} ({} files)",
                minutes(indexed),
                project.indexed_files
            );
        }
        if project.session_count > 0 {
            let last = project.last_session.as_ref().map_or_else(
                || "0001-01-01 00:00".to_string(),
                |t| minutes(t).to_string(),
            );
            let _ = writeln!(out, "  Sessions: {} (last {last})", project.session_count);
        }
        if !project.last_work.is_empty() {
            let _ = writeln!(out, "  Last work: {}", project.last_work);
        }
        out.push('\n');
    }
    ToolResult::text(out)
}

pub(crate) fn search_projects(runtime: &Runtime, args: &Args) -> ToolResult {
    if let Err(e) = args::require(args, &["query"]) {
        return ToolResult::error(e);
    }
    let projects = match history(runtime) {
        Ok(projects) => projects,
        Err(reply) => return reply,
    };
    let query = args::string(args, "query", "");
    let matches = projects.search_projects(query);
    if matches.is_empty() {
        return ToolResult::text(format!("No projects match {}", quote(query)));
    }
    let mut out = format!(
        "Projects matching {} ({}):\n\n",
        quote(query),
        matches.len()
    );
    for project in &matches {
        let _ = writeln!(
            out,
            "- {}\n  Path: {}\n  Language: {}",
            project.name, project.path, project.language
        );
        if !project.last_work.is_empty() {
            let _ = writeln!(out, "  Last work: {}", project.last_work);
        }
        out.push('\n');
    }
    ToolResult::text(out)
}

pub(crate) fn register_project(runtime: &Runtime, args: &Args) -> ToolResult {
    let projects = match history(runtime) {
        Ok(projects) => projects,
        Err(reply) => return reply,
    };
    let path = match directory(runtime, args, "Invalid project path") {
        Ok(path) => path,
        Err(reply) => return reply,
    };
    let language = args::string(args, "language", detect_language(&path));
    let last_work = args::string(args, "last_work", "");
    let path = path.to_string_lossy();
    if let Err(e) = projects.register_project(&path, language, last_work) {
        return ToolResult::error(format!("Failed to register project: {e:#}"));
    }
    let mut out = format!("Registered project: {path}\nLanguage: {language}");
    if !last_work.is_empty() {
        let _ = write!(out, "\nLast work: {last_work}");
    }
    ToolResult::text(out)
}

pub(crate) fn get_project_activity(runtime: &Runtime, args: &Args) -> ToolResult {
    let projects = match history(runtime) {
        Ok(projects) => projects,
        Err(reply) => return reply,
    };
    let path = match directory(runtime, args, "Invalid project path") {
        Ok(path) => path,
        Err(reply) => return reply,
    };
    let path = path.to_string_lossy();
    let Some(project) = projects.get_project(&path) else {
        return ToolResult::text(format!(
            "Project not recorded yet: {path}. Index it or create a session first."
        ));
    };
    let mut out = format!(
        "Activity for {} ({})\n\nLanguage: {}\nSessions: {}\n",
        project.name, project.path, project.language, project.session_count
    );
    if let Some(last) = &project.last_session {
        let _ = writeln!(out, "Last session: {}", minutes(last));
    }
    if let Some(indexed) = &project.last_indexed {
        let _ = writeln!(
            out,
            "Last indexed: {} ({} files)",
            minutes(indexed),
            project.indexed_files
        );
    }
    if !project.last_work.is_empty() {
        let _ = writeln!(out, "Last work: {}", project.last_work);
    }
    let sessions = runtime.sessions.list_sessions();
    let mut matching = sessions
        .iter()
        .filter(|s| s.project_id == project.path || s.project_id == project.name)
        .take(10)
        .peekable();
    if matching.peek().is_some() {
        out.push_str("\nRecent sessions:\n");
    }
    for session in matching {
        let _ = writeln!(
            out,
            "- {} ({} messages, updated {})",
            session.id,
            session.messages.len(),
            minutes(&session.updated_at)
        );
    }
    ToolResult::text(out)
}
