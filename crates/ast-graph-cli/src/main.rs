mod commands;
mod git;

use anyhow::Result;
use ast_graph_storage::GraphStorage;
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum BackendArg {
    Sqlite,
    Falkor,
}

#[derive(Parser)]
#[command(name = "ast-graph", about = "AST Compressor + Graph Visualizer")]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Which database backend to use.
    #[arg(long, value_enum, default_value_t = BackendArg::Sqlite, global = true)]
    backend: BackendArg,

    /// Path to SQLite database (default: .ast-graph/graph.db in project root).
    /// Only used when --backend=sqlite.
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    /// FalkorDB connection URL (e.g. "falkor://127.0.0.1:6379").
    /// Only used when --backend=falkor.
    #[arg(
        long,
        global = true,
        env = "FALKOR_URL",
        default_value = "falkor://127.0.0.1:6379"
    )]
    falkor_url: String,

    /// FalkorDB graph name.
    #[arg(long, global = true, default_value = "code_graph")]
    falkor_graph_name: String,
}

#[derive(Subcommand)]
enum Commands {
    /// Scan a directory and build the code graph
    Scan {
        /// Path to scan
        path: String,

        /// Clear existing graph before scanning
        #[arg(long)]
        clean: bool,

        /// Skip doc-comment extraction (smaller graph, faster scan).
        /// By default doc comments are extracted for functions, methods, classes, etc.
        #[arg(long)]
        no_doc_comments: bool,
    },

    /// Export the graph in various formats
    Export {
        /// Output format: json, dot, ai-context
        #[arg(short, long, default_value = "json")]
        format: String,

        /// Output file (stdout if not specified)
        #[arg(short, long)]
        output: Option<String>,

        /// Max tokens for ai-context format
        #[arg(long)]
        max_tokens: Option<usize>,
    },

    /// Run a backend-native query (SQL for SQLite, Cypher for FalkorDB)
    Query {
        /// Query string
        query: String,
    },

    /// Show graph statistics
    Stats,

    /// Show the most connected symbols (architectural hotspots)
    Hotspots {
        /// Number of results
        #[arg(short, long, default_value = "20")]
        limit: i32,
    },

    /// Trace call chain from a function (by name)
    CallChain {
        /// Function name to trace from
        name: String,

        /// Max depth
        #[arg(short, long, default_value = "3")]
        depth: i32,
    },

    /// Look up a symbol by name — shows callers, callees, and members
    Symbol {
        /// Symbol name (partial match supported, e.g. "FinalSelection" or "TeamOnSet.save")
        name: String,

        /// Show only callers (who calls this symbol)
        #[arg(long)]
        callers: bool,

        /// Show only callees (what this symbol calls)
        #[arg(long)]
        callees: bool,

        /// Show only members (methods/properties of a class)
        #[arg(long)]
        members: bool,

        /// Max number of search results to show when name is ambiguous
        #[arg(short, long, default_value = "10")]
        limit: usize,
    },

    /// List functions/methods/constructors with no inbound CALLS edges (likely dead)
    DeadCode {
        /// Max results to show
        #[arg(short, long, default_value = "200")]
        limit: i32,

        /// Comma-separated list of kinds to include (default: Function,Method,Constructor)
        #[arg(long)]
        kinds: Option<String>,

        /// Include vendored/generated files (node_modules, dist/, .min.js, …)
        #[arg(long)]
        include_all: bool,
    },

    /// "If I change X, what else might break?" — reverse call-graph traversal from a symbol
    BlastRadius {
        /// Symbol name (partial match supported)
        name: String,

        /// How many CALLS hops upstream to traverse
        #[arg(short, long, default_value = "2")]
        depth: i32,

        /// Also annotate each caller file with its recent git churn
        #[arg(long)]
        with_recency: bool,

        /// Window size for --with-recency (days)
        #[arg(long, default_value = "30")]
        recency_days: u32,

        /// Path to the git repo (default: current directory)
        #[arg(long)]
        repo: Option<PathBuf>,
    },

    /// Map a git diff to symbols — shows every symbol the diff hunks actually touched
    ChangedSymbols {
        /// Base ref to diff against (e.g. "origin/main"). Omit to diff uncommitted
        /// working-tree changes against HEAD.
        #[arg(long)]
        base: Option<String>,

        /// For each changed symbol, also print its direct callers
        #[arg(long)]
        callers: bool,

        /// Path to the git repo (default: current directory)
        #[arg(long)]
        repo: Option<PathBuf>,
    },

    /// Full-text keyword search over names, signatures, doc comments (BM25)
    Search {
        /// Query string (one or more keywords)
        query: String,

        /// Number of results
        #[arg(short, long, default_value = "20")]
        limit: usize,
    },

    /// List extracted HTTP routes
    Routes {
        /// Number of results
        #[arg(short, long, default_value = "100")]
        limit: usize,
    },

    /// List traced execution flows (processes)
    Processes {
        /// Number of results
        #[arg(short, long, default_value = "20")]
        limit: usize,
    },

    /// Run as an MCP server over stdio (for Claude Code, Cursor, Codex, etc.)
    Mcp,

    /// Long-term cross-repo memory: store and recall session context, decisions,
    /// and insights. Lives in the global ~/.ast-graph/memory.db, scoped per project.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,

        /// Project root the memory belongs to (default: current directory).
        #[arg(long, global = true)]
        project: Option<PathBuf>,

        /// Path to the memory database (default: ~/.ast-graph/memory.db).
        #[arg(long, global = true)]
        memory_db: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum MemoryAction {
    /// Save a memory
    Add {
        /// Short title
        title: String,
        /// Full content (the fact, decision, or context to remember)
        content: String,
        /// note | decision | insight | task | session
        #[arg(short, long, default_value = "note")]
        kind: String,
        /// Space-separated tags
        #[arg(short, long, default_value = "")]
        tags: String,
        /// Comma-separated symbol names / file paths this memory is about
        #[arg(short, long)]
        anchors: Option<String>,
        /// Session id grouping memories written together
        #[arg(long)]
        session: Option<String>,
    },
    /// Full-text search memories (BM25)
    Search {
        query: String,
        /// Search across every project, not just the current one
        #[arg(long)]
        all_projects: bool,
        #[arg(short, long, default_value = "10")]
        limit: usize,
    },
    /// List recent memories, newest first
    List {
        /// Filter by kind (note | decision | insight | task | session)
        #[arg(short, long)]
        kind: Option<String>,
        /// List across every project
        #[arg(long)]
        all_projects: bool,
        #[arg(short, long, default_value = "20")]
        limit: usize,
    },
    /// Show one memory in full
    Show { id: i64 },
    /// Archive (soft-delete) a memory
    Archive { id: i64 },
    /// "Where did we leave off?" — last session summary + recent memories
    Resume {
        #[arg(short, long, default_value = "10")]
        limit: usize,
    },
    /// List every project that has memories
    Projects,
}

/// Build the chosen backend. For SQLite we resolve the default path against
/// the scan target when available, otherwise against the current directory.
fn build_storage(cli: &Cli, fallback_root: &Path) -> Result<Box<dyn GraphStorage>> {
    match cli.backend {
        BackendArg::Sqlite => {
            let db_file = cli
                .db
                .clone()
                .unwrap_or_else(|| ast_graph_storage::default_db_path(fallback_root));
            ast_graph_storage::open_sqlite(&db_file)
        }
        BackendArg::Falkor => {
            let cfg = ast_graph_storage::FalkorConfig {
                url: cli.falkor_url.clone(),
                graph_name: cli.falkor_graph_name.clone(),
            };
            ast_graph_storage::open_falkor(cfg)
        }
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ast_graph=info".into()),
        )
        .init();

    let cli = Cli::parse();

    // Export doesn't touch storage — it's a pure parse+resolve pipeline.
    if let Commands::Export {
        format,
        output,
        max_tokens,
    } = &cli.command
    {
        return commands::export::run(format, output.as_deref(), *max_tokens);
    }

    // Memory lives in its own global store — no graph backend needed.
    if let Commands::Memory {
        action,
        project,
        memory_db,
    } = &cli.command
    {
        return run_memory(action, project.as_deref(), memory_db.as_deref());
    }

    // Resolve the default SQLite path against the scan target when available.
    let fallback_root = match &cli.command {
        Commands::Scan { path, .. } => Path::new(path).canonicalize()?,
        _ => Path::new(".").canonicalize()?,
    };
    let storage = build_storage(&cli, &fallback_root)?;

    match cli.command {
        Commands::Scan { path, clean, no_doc_comments } => {
            commands::scan::run(&path, storage.as_ref(), clean, no_doc_comments)?;
        }
        Commands::Export { .. } => unreachable!("handled above"),
        Commands::Query { query } => {
            commands::query::run(&query, storage.as_ref())?;
        }
        Commands::Stats => {
            commands::stats::run(storage.as_ref())?;
        }
        Commands::Hotspots { limit } => {
            commands::hotspots::run(limit, storage.as_ref())?;
        }
        Commands::CallChain { name, depth } => {
            commands::call_chain::run(&name, depth, storage.as_ref())?;
        }
        Commands::Symbol {
            name,
            callers,
            callees,
            members,
            limit,
        } => {
            commands::symbol::run(&name, callers, callees, members, limit, storage.as_ref())?;
        }
        Commands::DeadCode {
            limit,
            kinds,
            include_all,
        } => {
            commands::dead_code::run(storage.as_ref(), limit, kinds.as_deref(), include_all)?;
        }
        Commands::BlastRadius {
            name,
            depth,
            with_recency,
            recency_days,
            repo,
        } => {
            let repo_root = match repo {
                Some(p) => p,
                None => Path::new(".").canonicalize()?,
            };
            commands::blast_radius::run(
                &name,
                depth,
                storage.as_ref(),
                with_recency,
                recency_days,
                &repo_root,
            )?;
        }
        Commands::ChangedSymbols { base, callers, repo } => {
            let repo_root = match repo {
                Some(p) => p,
                None => Path::new(".").canonicalize()?,
            };
            commands::changed_symbols::run(
                storage.as_ref(),
                base.as_deref(),
                &repo_root,
                callers,
            )?;
        }
        Commands::Search { query, limit } => {
            commands::search::run(&query, limit, storage.as_ref())?;
        }
        Commands::Routes { limit } => {
            commands::routes::run(limit, storage.as_ref())?;
        }
        Commands::Processes { limit } => {
            commands::processes::run(limit, storage.as_ref())?;
        }
        Commands::Mcp => {
            commands::mcp::run(storage.as_ref(), &fallback_root)?;
        }
        Commands::Memory { .. } => unreachable!("handled above"),
    }

    Ok(())
}

fn run_memory(
    action: &MemoryAction,
    project: Option<&Path>,
    memory_db: Option<&Path>,
) -> Result<()> {
    let store = match memory_db {
        Some(p) => ast_graph_storage::MemoryStore::open(p)?,
        None => ast_graph_storage::MemoryStore::open_default()?,
    };
    let project_root = match project {
        Some(p) => p.to_path_buf(),
        None => Path::new(".").to_path_buf(),
    };
    let project_key = ast_graph_storage::project_key(&project_root);

    match action {
        MemoryAction::Add {
            title,
            content,
            kind,
            tags,
            anchors,
            session,
        } => commands::memory::add(
            &store,
            &project_key,
            title,
            content,
            kind,
            tags,
            anchors.as_deref(),
            session.as_deref(),
        ),
        MemoryAction::Search {
            query,
            all_projects,
            limit,
        } => {
            let scope = if *all_projects { None } else { Some(project_key.as_str()) };
            commands::memory::search(&store, query, scope, *limit)
        }
        MemoryAction::List {
            kind,
            all_projects,
            limit,
        } => {
            let scope = if *all_projects { None } else { Some(project_key.as_str()) };
            commands::memory::list(&store, scope, kind.as_deref(), *limit)
        }
        MemoryAction::Show { id } => commands::memory::show(&store, *id),
        MemoryAction::Archive { id } => commands::memory::archive(&store, *id),
        MemoryAction::Resume { limit } => commands::memory::resume(&store, &project_key, *limit),
        MemoryAction::Projects => commands::memory::projects(&store),
    }
}
