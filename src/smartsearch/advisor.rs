//! Suggests what else to read for a task, from the concepts of a file and the
//! words of the task description.

use std::collections::HashSet;
use std::path::Path;

use serde::Serialize;

use super::{lower, SemanticSearch};
use crate::util;

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ContextSuggestion {
    /// A file path, or a "concept:", "related:", or "type:" reference.
    pub file_path: String,
    pub reason: String,
    pub priority: u32,
    /// "context", "related", "test", or "refactoring".
    #[serde(rename = "type")]
    pub kind: &'static str,
}

/// Words that mark a kind of task, and what that kind of task suggests.
type TaskRule = (
    &'static [&'static str],
    &'static [(&'static str, &'static str, u32, &'static str)],
);

const TASK_RULES: &[TaskRule] = &[
    (
        &["auth", "login", "password"],
        &[
            (
                "concept:authentication",
                "Task involves authentication",
                10,
                "context",
            ),
            (
                "concept:security",
                "May need security-related context",
                9,
                "context",
            ),
        ],
    ),
    (
        &["database", "db", "save", "query"],
        &[(
            "concept:database",
            "Task involves database operations",
            10,
            "context",
        )],
    ),
    (
        &["api", "endpoint", "request", "http"],
        &[("concept:api", "Task involves API endpoints", 10, "context")],
    ),
    (
        &["test", "mock"],
        &[("type:test", "Task involves testing", 10, "test")],
    ),
    (
        &["refactor", "improve", "clean"],
        &[
            (
                "concept:error_handling",
                "May need to review error handling",
                8,
                "context",
            ),
            (
                "type:refactoring",
                "Running refactoring analysis",
                10,
                "refactoring",
            ),
        ],
    ),
    (
        &["performance", "optimize", "speed"],
        &[
            (
                "concept:cache",
                "May benefit from caching context",
                9,
                "context",
            ),
            (
                "concept:async",
                "May need async/concurrent patterns",
                8,
                "context",
            ),
        ],
    ),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct ContextAdvisor {
    semantic: SemanticSearch,
}

impl ContextAdvisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_suggestions_for_task(
        &self,
        file_path: &str,
        content: &str,
        task_description: &str,
    ) -> Vec<ContextSuggestion> {
        let mut suggestions = Vec::new();
        for concept in self.semantic.detect_concepts(file_path, content) {
            for related in self.semantic.get_related_concepts(concept) {
                suggestions.push(ContextSuggestion {
                    file_path: format!("related:{related}"),
                    reason: format!("Related to detected concept: {concept}"),
                    priority: 3,
                    kind: "related",
                });
            }
        }
        let task = lower(task_description);
        for (words, suggested) in TASK_RULES {
            if words.iter().any(|word| task.contains(word)) {
                suggestions.extend(suggested.iter().map(|&(target, reason, priority, kind)| {
                    ContextSuggestion {
                        file_path: target.to_string(),
                        reason: reason.to_string(),
                        priority,
                        kind,
                    }
                }));
            }
        }
        suggestions
    }

    /// The project files that match a concept suggested for the task.
    pub fn recommend_context_files<S: AsRef<str>>(
        &self,
        file_path: &str,
        task: &str,
        project_files: &[S],
    ) -> Vec<ContextSuggestion> {
        let suggestions = self.get_suggestions_for_task(file_path, &read(file_path), task);
        let mut recommendations = Vec::new();
        for suggestion in &suggestions {
            let Some(concept) = suggestion.file_path.strip_prefix("concept:") else {
                continue;
            };
            for file in project_files {
                let file = file.as_ref();
                if self
                    .semantic
                    .detect_concepts(file, &read(file))
                    .contains(&concept)
                {
                    recommendations.push(ContextSuggestion {
                        file_path: file.to_string(),
                        reason: suggestion.reason.clone(),
                        priority: suggestion.priority,
                        kind: "related",
                    });
                }
            }
        }
        recommendations
    }

    pub fn generate_task_summary(&self, suggestions: &[ContextSuggestion]) -> String {
        if suggestions.is_empty() {
            return "No specific context suggestions for this task.".to_string();
        }
        let mut output = String::from("💡 Context Suggestions for this task:\n\n");
        for kind in ["context", "related", "test", "refactoring"] {
            let mut items = suggestions.iter().filter(|s| s.kind == kind).peekable();
            if items.peek().is_none() {
                continue;
            }
            output.push_str(&format!("📌 {kind}:\n"));
            let mut seen = HashSet::new();
            for s in items {
                if seen.insert(&s.file_path) {
                    output.push_str(&format!(
                        "   • {}\n      Reason: {}\n",
                        s.file_path, s.reason
                    ));
                }
            }
            output.push('\n');
        }
        output
    }

    /// Up to ten of the files that best match the concepts of a task.
    pub fn get_optimal_context_window<S: AsRef<str>>(
        &self,
        task_description: &str,
        available_files: &[S],
    ) -> Vec<String> {
        let suggestions = self.get_suggestions_for_task("", "", task_description);
        let mut scored: Vec<(&str, u32)> = Vec::new();
        for file in available_files {
            let file = file.as_ref();
            let concepts = self.semantic.detect_concepts(file, &read(file));
            let mut score = 0;
            for suggestion in &suggestions {
                let Some(wanted) = suggestion.file_path.strip_prefix("concept:") else {
                    continue;
                };
                for &concept in &concepts {
                    if concept == wanted {
                        score += suggestion.priority;
                    }
                    if self
                        .semantic
                        .get_related_concepts(concept)
                        .contains(&wanted)
                    {
                        score += suggestion.priority / 2;
                    }
                }
            }
            if score > 0 {
                scored.push((file, score));
            }
        }
        // An exchange sort, whose order among equal scores is kept as it was.
        for i in 0..scored.len() {
            for j in i + 1..scored.len() {
                if scored[j].1 > scored[i].1 {
                    scored.swap(i, j);
                }
            }
        }
        scored
            .into_iter()
            .take(10)
            .map(|(file, _)| file.to_string())
            .collect()
    }
}

/// The text of a file, or "" when it cannot be read.
fn read(path: &str) -> String {
    util::read_regular(Path::new(path), util::MAX_NAMED_FILE_BYTES)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}
