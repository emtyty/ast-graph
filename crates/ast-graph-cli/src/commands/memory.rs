//! `ast-graph memory` — long-term, cross-repo memory for AI coding sessions.
//!
//! Memories live in the global store (`~/.ast-graph/memory.db`), scoped by
//! project (the canonical repo root). This command is the human-facing side;
//! the MCP tools (`memory_save`, `memory_recall`, …) are the AI-facing side.

use anyhow::Result;
use ast_graph_storage::{MemoryStore, NewMemory};
use serde_json::Value;

#[allow(clippy::too_many_arguments)]
pub fn add(
    store: &MemoryStore,
    project: &str,
    title: &str,
    content: &str,
    kind: &str,
    tags: &str,
    anchors: Option<&str>,
    session_id: Option<&str>,
) -> Result<()> {
    let anchors: Vec<String> = anchors
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let id = store.save(&NewMemory {
        project: project.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        content: content.to_string(),
        anchors,
        tags: tags.to_string(),
        session_id: session_id.map(|s| s.to_string()),
    })?;
    println!("Saved memory #{} [{}] {}", id, kind, title);
    Ok(())
}

pub fn search(
    store: &MemoryStore,
    query: &str,
    project: Option<&str>,
    limit: usize,
) -> Result<()> {
    let results = store.search(query, project, limit)?;
    if results.is_empty() {
        println!("No memories match: {}", query);
        return Ok(());
    }
    let scope = project.map(|_| "this project").unwrap_or("all projects");
    println!("Top {} memories for: {} ({})\n", results.len(), query, scope);
    for m in &results {
        print_summary_line(m, project.is_none());
    }
    Ok(())
}

pub fn list(
    store: &MemoryStore,
    project: Option<&str>,
    kind: Option<&str>,
    limit: usize,
) -> Result<()> {
    let results = store.list(project, kind, limit)?;
    if results.is_empty() {
        println!("No memories yet. Add one with: ast-graph memory add <title> <content>");
        return Ok(());
    }
    println!("Memories ({}):\n", results.len());
    for m in &results {
        print_summary_line(m, project.is_none());
    }
    Ok(())
}

pub fn show(store: &MemoryStore, id: i64) -> Result<()> {
    match store.get(id)? {
        None => println!("No memory with id {}", id),
        Some(m) => {
            println!(
                "┌─ #{} [{}] {}",
                id,
                m["kind"].as_str().unwrap_or("?"),
                m["title"].as_str().unwrap_or("?")
            );
            println!("│  Project: {}", m["project"].as_str().unwrap_or("(global)"));
            println!(
                "│  Created: {}   Updated: {}",
                m["created_at"].as_str().unwrap_or("?"),
                m["updated_at"].as_str().unwrap_or("?")
            );
            if let Some(tags) = m["tags"].as_str() {
                if !tags.is_empty() {
                    println!("│  Tags: {}", tags);
                }
            }
            if let Some(anchors) = m["anchors"].as_array() {
                if !anchors.is_empty() {
                    let names: Vec<&str> = anchors.iter().filter_map(|a| a.as_str()).collect();
                    println!("│  Anchors: {}", names.join(", "));
                }
            }
            println!("│");
            for line in m["content"].as_str().unwrap_or("").lines() {
                println!("│  {}", line);
            }
            println!("└─");
        }
    }
    Ok(())
}

pub fn archive(store: &MemoryStore, id: i64) -> Result<()> {
    if store.archive(id)? {
        println!("Archived memory #{}", id);
    } else {
        println!("No memory with id {}", id);
    }
    Ok(())
}

pub fn resume(store: &MemoryStore, project: &str, limit: usize) -> Result<()> {
    let r = store.resume(project, limit)?;
    println!("Resume context for {}\n", project);
    match r.get("last_session").filter(|s| !s.is_null()) {
        Some(s) => {
            println!(
                "Last session — {} ({})",
                s["title"].as_str().unwrap_or("?"),
                s["created_at"].as_str().unwrap_or("?")
            );
            for line in s["content"].as_str().unwrap_or("").lines() {
                println!("  {}", line);
            }
        }
        None => println!("No session summary recorded yet."),
    }
    let recent = r["recent_memories"].as_array().cloned().unwrap_or_default();
    if !recent.is_empty() {
        println!("\nRecent memories ({}):\n", recent.len());
        for m in &recent {
            print_summary_line(m, false);
        }
    }
    Ok(())
}

pub fn projects(store: &MemoryStore) -> Result<()> {
    let rows = store.projects()?;
    if rows.is_empty() {
        println!("No memories in any project yet.");
        return Ok(());
    }
    println!("Projects with memories ({}):\n", rows.len());
    for p in &rows {
        println!(
            "{:>5}  {}  (last activity {})",
            p["memories"].as_i64().unwrap_or(0),
            p["project"].as_str().unwrap_or("(global)"),
            p["last_activity"].as_str().unwrap_or("?")
        );
    }
    Ok(())
}

fn print_summary_line(m: &Value, show_project: bool) {
    let id = m["id"].as_i64().unwrap_or(0);
    let kind = m["kind"].as_str().unwrap_or("?");
    let title = m["title"].as_str().unwrap_or("?");
    let created = m["created_at"].as_str().unwrap_or("?");
    println!("{:>5}. [{:>8}] {} ({})", id, kind, title, created);
    if show_project {
        println!("       in {}", m["project"].as_str().unwrap_or("(global)"));
    }
    let content = m["content"].as_str().unwrap_or("");
    if let Some(preview) = content.lines().next() {
        let preview = preview.trim();
        if !preview.is_empty() {
            let short: String = preview.chars().take(100).collect();
            println!("       {}", short);
        }
    }
}
